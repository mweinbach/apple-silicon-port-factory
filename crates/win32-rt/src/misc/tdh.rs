// Ported from Wine 11.23 dlls/tdh/ (LGPL-2.1-or-later)
//! `tdh.dll`: Trace Data Helper (ETW manifest loading, provider/field enumeration,
//! event schema decoding, property extraction, and `TdhFormatProperty`).

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::Guid;
use crate::strings::{le_u16, le_u32, le_u64, read_wide_z_opt};
use crate::types::err::*;
use crate::types::*;

mod best573;
// @exports TdhpGetBestTraceEventInfoWBEM
pub use best573::TdhpGetBestTraceEventInfoWBEM;
mod find574;
// @exports TdhpFindMatchClassFromWBEM
pub use find574::TdhpFindMatchClassFromWBEM;
mod map575;
// @exports TdhpGetEventMapInfoWBEM
pub use map575::TdhpGetEventMapInfoWBEM;
pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (tdh.h / evntcons.h, Win64)
// ---------------------------------------------------------------------------

pub const DECODING_SOURCE_XMLFILE: u32 = 0;

pub const EVENT_FIELD_TYPE_KEYWORD_INFORMATION: u32 = 0;
pub const EVENT_FIELD_TYPE_LEVEL_INFORMATION: u32 = 1;
pub const EVENT_FIELD_TYPE_CHANNEL_INFORMATION: u32 = 2;
pub const EVENT_FIELD_TYPE_PROVIDER_INFORMATION: u32 = 3;
pub const EVENT_FIELD_TYPE_TASK_INFORMATION: u32 = 4;
pub const EVENT_FIELD_TYPE_OPCODE_INFORMATION: u32 = 5;

pub const TDH_INTYPE_NULL: u16 = 0;
pub const TDH_INTYPE_UNICODESTRING: u16 = 1;
pub const TDH_INTYPE_ANSISTRING: u16 = 2;
pub const TDH_INTYPE_INT8: u16 = 3;
pub const TDH_INTYPE_UINT8: u16 = 4;
pub const TDH_INTYPE_INT16: u16 = 5;
pub const TDH_INTYPE_UINT16: u16 = 6;
pub const TDH_INTYPE_INT32: u16 = 7;
pub const TDH_INTYPE_UINT32: u16 = 8;
pub const TDH_INTYPE_INT64: u16 = 9;
pub const TDH_INTYPE_UINT64: u16 = 10;
pub const TDH_INTYPE_FLOAT: u16 = 11;
pub const TDH_INTYPE_DOUBLE: u16 = 12;
pub const TDH_INTYPE_BOOLEAN: u16 = 13;
pub const TDH_INTYPE_BINARY: u16 = 14;
pub const TDH_INTYPE_GUID: u16 = 15;
pub const TDH_INTYPE_POINTER: u16 = 16;
pub const TDH_INTYPE_FILETIME: u16 = 17;
pub const TDH_INTYPE_SYSTEMTIME: u16 = 18;
pub const TDH_INTYPE_HEXINT32: u16 = 20;
pub const TDH_INTYPE_HEXINT64: u16 = 21;
pub const TDH_INTYPE_MANIFEST_COUNTEDSTRING: u16 = 22;
pub const TDH_INTYPE_MANIFEST_COUNTEDANSISTRING: u16 = 23;
pub const TDH_INTYPE_UNICODECHAR: u16 = 300;
pub const TDH_INTYPE_ANSICHAR: u16 = 301;
pub const TDH_INTYPE_SIZET: u16 = 302;
pub const TDH_INTYPE_HEXDUMP: u16 = 303;

pub const TDH_OUTTYPE_NULL: u16 = 0;
pub const TDH_OUTTYPE_STRING: u16 = 1;
pub const TDH_OUTTYPE_HEXINT8: u16 = 14;
pub const TDH_OUTTYPE_HEXINT16: u16 = 15;
pub const TDH_OUTTYPE_HEXINT32: u16 = 16;
pub const TDH_OUTTYPE_HEXINT64: u16 = 17;

pub const ERROR_EVT_INVALID_EVENT_DATA: u32 = 15005;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct EVENT_DESCRIPTOR {
    pub Id: u16,
    pub Version: u8,
    pub Channel: u8,
    pub Level: u8,
    pub Opcode: u8,
    pub Task: u16,
    pub Keyword: u64,
}
const _: () = assert!(std::mem::size_of::<EVENT_DESCRIPTOR>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct EVENT_HEADER {
    pub Size: u16,
    pub HeaderType: u16,
    pub Flags: u16,
    pub EventProperty: u16,
    pub ThreadId: u32,
    pub ProcessId: u32,
    pub TimeStamp: i64,
    pub ProviderId: Guid,
    pub EventDescriptor: EVENT_DESCRIPTOR,
    pub KernelTime: u32,
    pub UserTime: u32,
    pub ActivityId: Guid,
}
const _: () = assert!(std::mem::size_of::<EVENT_HEADER>() == 80);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ETW_BUFFER_CONTEXT {
    pub ProcessorNumber: u8,
    pub Alignment: u8,
    pub LoggerId: u16,
}
const _: () = assert!(std::mem::size_of::<ETW_BUFFER_CONTEXT>() == 4);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EVENT_RECORD {
    pub EventHeader: EVENT_HEADER,
    pub BufferContext: ETW_BUFFER_CONTEXT,
    pub ExtendedDataCount: u16,
    pub UserDataLength: u16,
    pub ExtendedData: *mut c_void,
    pub UserData: *mut c_void,
    pub UserContext: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<EVENT_RECORD>() == 112);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TRACE_PROVIDER_INFO {
    pub ProviderGuid: Guid,
    pub SchemaSource: u32,
    pub ProviderNameOffset: u32,
}
const _: () = assert!(std::mem::size_of::<TRACE_PROVIDER_INFO>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PROVIDER_ENUMERATION_INFO_HEADER {
    pub NumberOfProviders: u32,
    pub Reserved: u32,
}
const _: () = assert!(std::mem::size_of::<PROVIDER_ENUMERATION_INFO_HEADER>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct EVENT_PROPERTY_INFO {
    pub Flags: u32,
    pub NameOffset: u32,
    pub InType: u16,
    pub OutType: u16,
    pub MapNameOffset: u32,
    pub Count: u16,
    pub Length: u16,
    pub Reserved: u32,
}
const _: () = assert!(std::mem::size_of::<EVENT_PROPERTY_INFO>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TRACE_EVENT_INFO_HEADER {
    pub ProviderGuid: Guid,
    pub EventGuid: Guid,
    pub EventDescriptor: EVENT_DESCRIPTOR,
    pub DecodingSource: u32,
    pub ProviderNameOffset: u32,
    pub LevelNameOffset: u32,
    pub ChannelNameOffset: u32,
    pub KeywordsNameOffset: u32,
    pub TaskNameOffset: u32,
    pub OpcodeNameOffset: u32,
    pub EventMessageOffset: u32,
    pub ProviderMessageOffset: u32,
    pub BinaryXMLOffset: u32,
    pub BinaryXMLSize: u32,
    pub EventNameOffset: u32,
    pub EventAttributesOffset: u32,
    pub PropertyCount: u32,
    pub TopLevelPropertyCount: u32,
    pub Flags: u32,
}
const _: () = assert!(std::mem::size_of::<TRACE_EVENT_INFO_HEADER>() == 112);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PROPERTY_DATA_DESCRIPTOR {
    pub PropertyName: u64,
    pub ArrayIndex: u32,
    pub Reserved: u32,
}
const _: () = assert!(std::mem::size_of::<PROPERTY_DATA_DESCRIPTOR>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PROVIDER_FIELD_INFO {
    pub NameOffset: u32,
    pub DescriptionOffset: u32,
    pub Value: u64,
}
const _: () = assert!(std::mem::size_of::<PROVIDER_FIELD_INFO>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PROVIDER_FIELD_INFOARRAY_HEADER {
    pub NumberOfElements: u32,
    pub FieldType: u32,
}
const _: () = assert!(std::mem::size_of::<PROVIDER_FIELD_INFOARRAY_HEADER>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TDH_CONTEXT {
    pub ParameterValue: u64,
    pub ParameterType: u32,
    pub ParameterSize: u32,
}
const _: () = assert!(std::mem::size_of::<TDH_CONTEXT>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PROVIDER_EVENT_INFO_HEADER {
    pub NumberOfEvents: u32,
    pub Reserved: u32,
}
const _: () = assert!(std::mem::size_of::<PROVIDER_EVENT_INFO_HEADER>() == 8);

// ---------------------------------------------------------------------------
// Manifest metadata registry & lightweight ETW XML parser
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ManifestProperty {
    name: String,
    in_type: u16,
    out_type: u16,
    length: u16,
}

#[derive(Clone, Debug)]
struct ManifestEvent {
    descriptor: EVENT_DESCRIPTOR,
    symbol: String,
    message: String,
    level_name: String,
    opcode_name: String,
    task_name: String,
    channel_name: String,
    keywords_name: String,
    properties: Vec<ManifestProperty>,
}

#[derive(Clone, Debug)]
struct ManifestFieldEntry {
    name: String,
    description: String,
    value: u64,
}

#[derive(Clone, Debug)]
struct ManifestProvider {
    source_path: String,
    guid: Guid,
    name: String,
    events: Vec<ManifestEvent>,
    levels: Vec<ManifestFieldEntry>,
    tasks: Vec<ManifestFieldEntry>,
    opcodes: Vec<ManifestFieldEntry>,
    keywords: Vec<ManifestFieldEntry>,
    channels: Vec<ManifestFieldEntry>,
}

struct TdhState {
    providers: Vec<ManifestProvider>,
    decoding_handles: HashMap<usize, Vec<TDH_CONTEXT>>,
}

impl Default for TdhState {
    fn default() -> Self {
        Self {
            providers: Vec::new(),
            decoding_handles: HashMap::new(),
        }
    }
}

fn tdh_state() -> &'static Mutex<TdhState> {
    static S: OnceLock<Mutex<TdhState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(TdhState::default()))
}

static NEXT_DECODING_HANDLE: AtomicUsize = AtomicUsize::new(0x5444_4800);

fn parse_guid_str(s: &str) -> Option<Guid> {
    let trimmed = s.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = trimmed.split('-').collect();
    if parts.len() != 5 {
        return None;
    }
    let d1 = u32::from_str_radix(parts[0], 16).ok()?;
    let d2 = u16::from_str_radix(parts[1], 16).ok()?;
    let d3 = u16::from_str_radix(parts[2], 16).ok()?;
    let p3 = u16::from_str_radix(parts[3], 16).ok()?;
    let p4 = u64::from_str_radix(parts[4], 16).ok()?;
    if parts[3].len() != 4 || parts[4].len() != 12 {
        return None;
    }
    let d4 = [
        (p3 >> 8) as u8,
        p3 as u8,
        (p4 >> 40) as u8,
        (p4 >> 32) as u8,
        (p4 >> 24) as u8,
        (p4 >> 16) as u8,
        (p4 >> 8) as u8,
        p4 as u8,
    ];
    Some(Guid::new(d1, d2, d3, d4))
}

fn parse_u64_auto(s: &str) -> Option<u64> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<u64>().ok()
    }
}

fn extract_xml_attr<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let ab = attr.as_bytes();
    let mut i = 0usize;
    while i + ab.len() + 2 < bytes.len() {
        if bytes[i..].starts_with(ab)
            && (i == 0 || bytes[i - 1].is_ascii_whitespace())
            && bytes.get(i + ab.len()) == Some(&b'=')
        {
            let qpos = i + ab.len() + 1;
            let quote = *bytes.get(qpos)?;
            if quote != b'"' && quote != b'\'' {
                i += 1;
                continue;
            }
            let start = qpos + 1;
            if let Some(rel_end) = bytes[start..].iter().position(|&b| b == quote) {
                return tag.get(start..start + rel_end);
            }
        }
        i += 1;
    }
    None
}

fn win_intype_from_name(name: &str) -> (u16, u16) {
    let short = name.rsplit(':').next().unwrap_or(name);
    match short {
        "UnicodeString" => (TDH_INTYPE_UNICODESTRING, 0),
        "AnsiString" => (TDH_INTYPE_ANSISTRING, 0),
        "Int8" => (TDH_INTYPE_INT8, 1),
        "UInt8" => (TDH_INTYPE_UINT8, 1),
        "Int16" => (TDH_INTYPE_INT16, 2),
        "UInt16" => (TDH_INTYPE_UINT16, 2),
        "Int32" => (TDH_INTYPE_INT32, 4),
        "UInt32" => (TDH_INTYPE_UINT32, 4),
        "Int64" => (TDH_INTYPE_INT64, 8),
        "UInt64" => (TDH_INTYPE_UINT64, 8),
        "Float" => (TDH_INTYPE_FLOAT, 4),
        "Double" => (TDH_INTYPE_DOUBLE, 8),
        "Boolean" => (TDH_INTYPE_BOOLEAN, 4),
        "Binary" => (TDH_INTYPE_BINARY, 0),
        "GUID" => (TDH_INTYPE_GUID, 16),
        "Pointer" => (TDH_INTYPE_POINTER, 8),
        "FILETIME" => (TDH_INTYPE_FILETIME, 8),
        "SYSTEMTIME" => (TDH_INTYPE_SYSTEMTIME, 16),
        "HexInt32" => (TDH_INTYPE_HEXINT32, 4),
        "HexInt64" => (TDH_INTYPE_HEXINT64, 8),
        _ => (TDH_INTYPE_UINT32, 4),
    }
}

fn parse_manifest_xml(xml: &str, source_path: &str) -> Vec<ManifestProvider> {
    let mut providers = Vec::new();
    let mut strings: HashMap<String, String> = HashMap::new();
    let mut templates: HashMap<String, Vec<ManifestProperty>> = HashMap::new();
    let mut current_template: Option<String> = None;

    // Collect stringTable and templates first.
    let mut pos = 0usize;
    while let Some(open) = xml.get(pos..).and_then(|s| s.find('<')) {
        let start = pos + open;
        let Some(rel_close) = xml.get(start..).and_then(|s| s.find('>')) else {
            break;
        };
        let end = start + rel_close + 1;
        let tag = &xml[start..end];
        pos = end;

        if tag.starts_with("<string ") {
            if let (Some(id), Some(val)) =
                (extract_xml_attr(tag, "id"), extract_xml_attr(tag, "value"))
            {
                strings.insert(id.to_string(), val.to_string());
            }
        } else if tag.starts_with("<template ") {
            if let Some(tid) = extract_xml_attr(tag, "tid") {
                templates.entry(tid.to_string()).or_default();
                if !tag.ends_with("/>") {
                    current_template = Some(tid.to_string());
                }
            }
        } else if tag.starts_with("</template>") {
            current_template = None;
        } else if tag.starts_with("<data ") {
            if let Some(ref tid) = current_template {
                if let Some(name) = extract_xml_attr(tag, "name") {
                    let in_attr = extract_xml_attr(tag, "inType").unwrap_or("win:UInt32");
                    let (in_type, default_len) = win_intype_from_name(in_attr);
                    let length = extract_xml_attr(tag, "length")
                        .and_then(|l| l.parse::<u16>().ok())
                        .unwrap_or(default_len);
                    templates.entry(tid.clone()).or_default().push(ManifestProperty {
                        name: name.to_string(),
                        in_type,
                        out_type: TDH_OUTTYPE_NULL,
                        length,
                    });
                }
            }
        }
    }

    let resolve_str = |s: &str| -> String {
        if let Some(inner) = s.strip_prefix("$(string.").and_then(|r| r.strip_suffix(')')) {
            strings.get(inner).cloned().unwrap_or_else(|| s.to_string())
        } else {
            s.to_string()
        }
    };

    // Parse providers, fields, and events.
    let mut cur_provider: Option<ManifestProvider> = None;
    let mut pos = 0usize;
    while let Some(open) = xml.get(pos..).and_then(|s| s.find('<')) {
        let start = pos + open;
        let Some(rel_close) = xml.get(start..).and_then(|s| s.find('>')) else {
            break;
        };
        let end = start + rel_close + 1;
        let tag = &xml[start..end];
        pos = end;

        if tag.starts_with("<provider ") {
            let name = extract_xml_attr(tag, "name").unwrap_or("").to_string();
            let guid = extract_xml_attr(tag, "guid")
                .and_then(parse_guid_str)
                .unwrap_or(Guid::ZERO);
            cur_provider = Some(ManifestProvider {
                source_path: source_path.to_string(),
                guid,
                name,
                events: Vec::new(),
                levels: Vec::new(),
                tasks: Vec::new(),
                opcodes: Vec::new(),
                keywords: Vec::new(),
                channels: Vec::new(),
            });
            if tag.ends_with("/>") {
                if let Some(p) = cur_provider.take() {
                    providers.push(p);
                }
            }
        } else if tag.starts_with("</provider>") {
            if let Some(p) = cur_provider.take() {
                providers.push(p);
            }
        } else if let Some(ref mut prov) = cur_provider {
            if tag.starts_with("<level ") {
                if let (Some(name), Some(val)) = (
                    extract_xml_attr(tag, "name"),
                    extract_xml_attr(tag, "value").and_then(parse_u64_auto),
                ) {
                    let msg = extract_xml_attr(tag, "message")
                        .map(&resolve_str)
                        .unwrap_or_default();
                    prov.levels.push(ManifestFieldEntry {
                        name: name.to_string(),
                        description: msg,
                        value: val,
                    });
                }
            } else if tag.starts_with("<task ") {
                if let (Some(name), Some(val)) = (
                    extract_xml_attr(tag, "name"),
                    extract_xml_attr(tag, "value").and_then(parse_u64_auto),
                ) {
                    let msg = extract_xml_attr(tag, "message")
                        .map(&resolve_str)
                        .unwrap_or_default();
                    prov.tasks.push(ManifestFieldEntry {
                        name: name.to_string(),
                        description: msg,
                        value: val,
                    });
                }
            } else if tag.starts_with("<opcode ") {
                if let (Some(name), Some(val)) = (
                    extract_xml_attr(tag, "name"),
                    extract_xml_attr(tag, "value").and_then(parse_u64_auto),
                ) {
                    let msg = extract_xml_attr(tag, "message")
                        .map(&resolve_str)
                        .unwrap_or_default();
                    prov.opcodes.push(ManifestFieldEntry {
                        name: name.to_string(),
                        description: msg,
                        value: val,
                    });
                }
            } else if tag.starts_with("<keyword ") {
                if let (Some(name), Some(val)) = (
                    extract_xml_attr(tag, "name"),
                    extract_xml_attr(tag, "mask").and_then(parse_u64_auto),
                ) {
                    let msg = extract_xml_attr(tag, "message")
                        .map(&resolve_str)
                        .unwrap_or_default();
                    prov.keywords.push(ManifestFieldEntry {
                        name: name.to_string(),
                        description: msg,
                        value: val,
                    });
                }
            } else if tag.starts_with("<channel ") {
                if let Some(name) = extract_xml_attr(tag, "name") {
                    let val = extract_xml_attr(tag, "value")
                        .and_then(parse_u64_auto)
                        .unwrap_or(0);
                    let msg = extract_xml_attr(tag, "message")
                        .map(&resolve_str)
                        .unwrap_or_default();
                    prov.channels.push(ManifestFieldEntry {
                        name: name.to_string(),
                        description: msg,
                        value: val,
                    });
                }
            } else if tag.starts_with("<event ") {
                let id = extract_xml_attr(tag, "value")
                    .and_then(parse_u64_auto)
                    .unwrap_or(0) as u16;
                let version = extract_xml_attr(tag, "version")
                    .and_then(parse_u64_auto)
                    .unwrap_or(0) as u8;
                let level_name = extract_xml_attr(tag, "level").unwrap_or("").to_string();
                let level = prov
                    .levels
                    .iter()
                    .find(|l| l.name == level_name)
                    .map(|l| l.value as u8)
                    .unwrap_or_else(|| match level_name.as_str() {
                        "win:Critical" => 1,
                        "win:Error" => 2,
                        "win:Warning" => 3,
                        "win:Informational" => 4,
                        "win:Verbose" => 5,
                        _ => 0,
                    });
                let opcode_name = extract_xml_attr(tag, "opcode").unwrap_or("").to_string();
                let opcode = prov
                    .opcodes
                    .iter()
                    .find(|o| o.name == opcode_name)
                    .map(|o| o.value as u8)
                    .unwrap_or(0);
                let task_name = extract_xml_attr(tag, "task").unwrap_or("").to_string();
                let task = prov
                    .tasks
                    .iter()
                    .find(|t| t.name == task_name)
                    .map(|t| t.value as u16)
                    .unwrap_or(0);
                let channel_name = extract_xml_attr(tag, "channel").unwrap_or("").to_string();
                let channel = prov
                    .channels
                    .iter()
                    .find(|c| c.name == channel_name)
                    .map(|c| c.value as u8)
                    .unwrap_or(0);
                let keywords_name = extract_xml_attr(tag, "keywords").unwrap_or("").to_string();
                let mut kw_mask = 0u64;
                for kw_tok in keywords_name.split_whitespace() {
                    if let Some(k) = prov.keywords.iter().find(|k| k.name == kw_tok) {
                        kw_mask |= k.value;
                    }
                }
                let symbol = extract_xml_attr(tag, "symbol").unwrap_or("").to_string();
                let message = extract_xml_attr(tag, "message")
                    .map(&resolve_str)
                    .unwrap_or_default();
                let props = extract_xml_attr(tag, "template")
                    .and_then(|tid| templates.get(tid))
                    .cloned()
                    .unwrap_or_default();
                prov.events.push(ManifestEvent {
                    descriptor: EVENT_DESCRIPTOR {
                        Id: id,
                        Version: version,
                        Channel: channel,
                        Level: level,
                        Opcode: opcode,
                        Task: task,
                        Keyword: kw_mask,
                    },
                    symbol,
                    message,
                    level_name,
                    opcode_name,
                    task_name,
                    channel_name,
                    keywords_name,
                    properties: props,
                });
            }
        }
    }

    providers
}

fn push_wide_z(blob: &mut Vec<u8>, s: &str) -> u32 {
    if s.is_empty() {
        return 0;
    }
    let off = blob.len() as u32;
    for u in s.encode_utf16() {
        blob.extend_from_slice(&u.to_le_bytes());
    }
    blob.extend_from_slice(&0u16.to_le_bytes());
    off
}

fn serialize_event_info(prov: &ManifestProvider, ev: &ManifestEvent) -> Vec<u8> {
    let hdr_sz = std::mem::size_of::<TRACE_EVENT_INFO_HEADER>();
    let prop_sz = std::mem::size_of::<EVENT_PROPERTY_INFO>();
    let fixed_len = hdr_sz + ev.properties.len() * prop_sz;
    let mut blob = vec![0u8; fixed_len];

    let prov_off = push_wide_z(&mut blob, &prov.name);
    let level_off = push_wide_z(&mut blob, &ev.level_name);
    let chan_off = push_wide_z(&mut blob, &ev.channel_name);
    let kw_off = push_wide_z(&mut blob, &ev.keywords_name);
    let task_off = push_wide_z(&mut blob, &ev.task_name);
    let op_off = push_wide_z(&mut blob, &ev.opcode_name);
    let msg_off = push_wide_z(&mut blob, &ev.message);
    let name_off = push_wide_z(&mut blob, &ev.symbol);

    let mut prop_infos = Vec::with_capacity(ev.properties.len());
    for p in &ev.properties {
        let p_off = push_wide_z(&mut blob, &p.name);
        prop_infos.push(EVENT_PROPERTY_INFO {
            Flags: 0,
            NameOffset: p_off,
            InType: p.in_type,
            OutType: p.out_type,
            MapNameOffset: 0,
            Count: 1,
            Length: p.length,
            Reserved: 0,
        });
    }

    let hdr = TRACE_EVENT_INFO_HEADER {
        ProviderGuid: prov.guid,
        EventGuid: Guid::ZERO,
        EventDescriptor: ev.descriptor,
        DecodingSource: DECODING_SOURCE_XMLFILE,
        ProviderNameOffset: prov_off,
        LevelNameOffset: level_off,
        ChannelNameOffset: chan_off,
        KeywordsNameOffset: kw_off,
        TaskNameOffset: task_off,
        OpcodeNameOffset: op_off,
        EventMessageOffset: msg_off,
        ProviderMessageOffset: 0,
        BinaryXMLOffset: 0,
        BinaryXMLSize: 0,
        EventNameOffset: name_off,
        EventAttributesOffset: 0,
        PropertyCount: prop_infos.len() as u32,
        TopLevelPropertyCount: prop_infos.len() as u32,
        Flags: 0,
    };

    unsafe {
        std::ptr::copy_nonoverlapping(
            &hdr as *const TRACE_EVENT_INFO_HEADER as *const u8,
            blob.as_mut_ptr(),
            hdr_sz,
        );
        for (i, pi) in prop_infos.iter().enumerate() {
            std::ptr::copy_nonoverlapping(
                pi as *const EVENT_PROPERTY_INFO as *const u8,
                blob.as_mut_ptr().add(hdr_sz + i * prop_sz),
                prop_sz,
            );
        }
    }
    blob
}

fn measure_property_len(prop: &ManifestProperty, data: &[u8], ptr_size: usize) -> Option<usize> {
    match prop.in_type {
        TDH_INTYPE_UNICODESTRING => {
            let mut i = 0usize;
            while i + 1 < data.len() {
                if data[i] == 0 && data[i + 1] == 0 {
                    return Some(i + 2);
                }
                i += 2;
            }
            Some(data.len())
        }
        TDH_INTYPE_ANSISTRING => {
            if let Some(nul) = data.iter().position(|&b| b == 0) {
                Some(nul + 1)
            } else {
                Some(data.len())
            }
        }
        TDH_INTYPE_MANIFEST_COUNTEDSTRING | TDH_INTYPE_MANIFEST_COUNTEDANSISTRING => {
            let n = le_u16(data, 0)? as usize;
            let total = 2usize.checked_add(n)?;
            (total <= data.len()).then_some(total)
        }
        TDH_INTYPE_INT8 | TDH_INTYPE_UINT8 | TDH_INTYPE_ANSICHAR => {
            (data.len() >= 1).then_some(1)
        }
        TDH_INTYPE_INT16 | TDH_INTYPE_UINT16 | TDH_INTYPE_UNICODECHAR => {
            (data.len() >= 2).then_some(2)
        }
        TDH_INTYPE_INT32
        | TDH_INTYPE_UINT32
        | TDH_INTYPE_FLOAT
        | TDH_INTYPE_BOOLEAN
        | TDH_INTYPE_HEXINT32 => (data.len() >= 4).then_some(4),
        TDH_INTYPE_INT64 | TDH_INTYPE_UINT64 | TDH_INTYPE_DOUBLE | TDH_INTYPE_FILETIME
        | TDH_INTYPE_HEXINT64 => (data.len() >= 8).then_some(8),
        TDH_INTYPE_GUID | TDH_INTYPE_SYSTEMTIME => (data.len() >= 16).then_some(16),
        TDH_INTYPE_POINTER | TDH_INTYPE_SIZET => (data.len() >= ptr_size).then_some(ptr_size),
        _ => {
            let sz = prop.length as usize;
            (sz <= data.len()).then_some(sz)
        }
    }
}

fn find_property_span(
    prov_id: &Guid,
    desc: &EVENT_DESCRIPTOR,
    user_data: &[u8],
    prop_name: &str,
    ptr_size: usize,
) -> Result<(usize, usize), u32> {
    let st = tdh_state().lock().unwrap_or_else(|e| e.into_inner());
    let prov = st
        .providers
        .iter()
        .find(|p| p.guid == *prov_id)
        .ok_or(ERROR_NOT_FOUND)?;
    let ev = prov
        .events
        .iter()
        .find(|e| e.descriptor.Id == desc.Id && e.descriptor.Version == desc.Version)
        .or_else(|| prov.events.iter().find(|e| e.descriptor.Id == desc.Id))
        .ok_or(ERROR_NOT_FOUND)?;

    let mut off = 0usize;
    for prop in &ev.properties {
        let slice = user_data.get(off..).ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
        let len = measure_property_len(prop, slice, ptr_size).ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
        if prop.name.eq_ignore_ascii_case(prop_name) {
            return Ok((off, len));
        }
        off += len;
    }
    Err(ERROR_NOT_FOUND)
}

fn format_tdh_value(
    pointer_size: u32,
    in_type: u16,
    out_type: u16,
    prop_len: u16,
    data: &[u8],
) -> Result<(String, u16), u32> {
    let ptr_sz = if pointer_size == 4 { 4 } else { 8 };
    match in_type {
        TDH_INTYPE_NULL => Ok((String::new(), 0)),
        TDH_INTYPE_UNICODESTRING => {
            let max_bytes = if prop_len > 0 {
                (prop_len as usize).min(data.len())
            } else {
                data.len()
            };
            let mut units = Vec::new();
            let mut i = 0usize;
            while i + 1 < max_bytes {
                let u = u16::from_le_bytes([data[i], data[i + 1]]);
                i += 2;
                if u == 0 {
                    break;
                }
                units.push(u);
            }
            let consumed = if prop_len > 0 { max_bytes } else { i };
            Ok((String::from_utf16_lossy(&units), consumed as u16))
        }
        TDH_INTYPE_ANSISTRING => {
            let max_bytes = if prop_len > 0 {
                (prop_len as usize).min(data.len())
            } else {
                data.len()
            };
            let slice = &data[..max_bytes];
            let end = slice.iter().position(|&b| b == 0).unwrap_or(max_bytes);
            let consumed = if prop_len > 0 {
                max_bytes
            } else {
                (end + 1).min(max_bytes)
            };
            Ok((
                String::from_utf8_lossy(&slice[..end]).into_owned(),
                consumed as u16,
            ))
        }
        TDH_INTYPE_MANIFEST_COUNTEDSTRING => {
            let n = le_u16(data, 0).ok_or(ERROR_EVT_INVALID_EVENT_DATA)? as usize;
            let payload = data.get(2..2 + n).ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
            let mut units = Vec::with_capacity(n / 2);
            let mut i = 0;
            while i + 1 < payload.len() {
                units.push(u16::from_le_bytes([payload[i], payload[i + 1]]));
                i += 2;
            }
            Ok((String::from_utf16_lossy(&units), (2 + n) as u16))
        }
        TDH_INTYPE_MANIFEST_COUNTEDANSISTRING => {
            let n = le_u16(data, 0).ok_or(ERROR_EVT_INVALID_EVENT_DATA)? as usize;
            let payload = data.get(2..2 + n).ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
            Ok((String::from_utf8_lossy(payload).into_owned(), (2 + n) as u16))
        }
        TDH_INTYPE_INT8 => {
            let v = *data.first().ok_or(ERROR_EVT_INVALID_EVENT_DATA)? as i8;
            Ok((format!("{v}"), 1))
        }
        TDH_INTYPE_UINT8 => {
            let v = *data.first().ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
            let s = if out_type == TDH_OUTTYPE_HEXINT8 {
                format!("0x{v:X}")
            } else {
                format!("{v}")
            };
            Ok((s, 1))
        }
        TDH_INTYPE_INT16 => {
            let v = le_u16(data, 0).ok_or(ERROR_EVT_INVALID_EVENT_DATA)? as i16;
            Ok((format!("{v}"), 2))
        }
        TDH_INTYPE_UINT16 => {
            let v = le_u16(data, 0).ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
            let s = if out_type == TDH_OUTTYPE_HEXINT16 {
                format!("0x{v:X}")
            } else {
                format!("{v}")
            };
            Ok((s, 2))
        }
        TDH_INTYPE_INT32 => {
            let v = le_u32(data, 0).ok_or(ERROR_EVT_INVALID_EVENT_DATA)? as i32;
            Ok((format!("{v}"), 4))
        }
        TDH_INTYPE_UINT32 => {
            let v = le_u32(data, 0).ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
            let s = if out_type == TDH_OUTTYPE_HEXINT32 {
                format!("0x{v:X}")
            } else {
                format!("{v}")
            };
            Ok((s, 4))
        }
        TDH_INTYPE_HEXINT32 => {
            let v = le_u32(data, 0).ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
            Ok((format!("0x{v:X}"), 4))
        }
        TDH_INTYPE_INT64 => {
            let v = le_u64(data, 0).ok_or(ERROR_EVT_INVALID_EVENT_DATA)? as i64;
            Ok((format!("{v}"), 8))
        }
        TDH_INTYPE_UINT64 => {
            let v = le_u64(data, 0).ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
            let s = if out_type == TDH_OUTTYPE_HEXINT64 {
                format!("0x{v:X}")
            } else {
                format!("{v}")
            };
            Ok((s, 8))
        }
        TDH_INTYPE_HEXINT64 => {
            let v = le_u64(data, 0).ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
            Ok((format!("0x{v:X}"), 8))
        }
        TDH_INTYPE_FLOAT => {
            let bits = le_u32(data, 0).ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
            let v = f32::from_bits(bits);
            Ok((format!("{v}"), 4))
        }
        TDH_INTYPE_DOUBLE => {
            let bits = le_u64(data, 0).ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
            let v = f64::from_bits(bits);
            Ok((format!("{v}"), 8))
        }
        TDH_INTYPE_BOOLEAN => {
            let sz = if prop_len == 1 { 1 } else { 4 };
            if data.len() < sz {
                return Err(ERROR_EVT_INVALID_EVENT_DATA);
            }
            let b = if sz == 1 {
                data[0] != 0
            } else {
                le_u32(data, 0).unwrap_or(0) != 0
            };
            Ok((if b { "true" } else { "false" }.to_string(), sz as u16))
        }
        TDH_INTYPE_GUID => {
            let b: [u8; 16] = data
                .get(..16)
                .and_then(|s| s.try_into().ok())
                .ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
            let g = Guid::from_bytes(b);
            let s = format!(
                "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
                g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6],
                g.d4[7]
            );
            Ok((s, 16))
        }
        TDH_INTYPE_POINTER | TDH_INTYPE_SIZET => {
            if ptr_sz == 4 {
                let v = le_u32(data, 0).ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
                Ok((format!("0x{v:X}"), 4))
            } else {
                let v = le_u64(data, 0).ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
                Ok((format!("0x{v:X}"), 8))
            }
        }
        TDH_INTYPE_FILETIME => {
            let ft = le_u64(data, 0).ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
            Ok((format!("0x{ft:016X}"), 8))
        }
        TDH_INTYPE_SYSTEMTIME => {
            if data.len() < 16 {
                return Err(ERROR_EVT_INVALID_EVENT_DATA);
            }
            let yr = le_u16(data, 0).unwrap_or(0);
            let mo = le_u16(data, 2).unwrap_or(0);
            let day = le_u16(data, 6).unwrap_or(0);
            let hr = le_u16(data, 8).unwrap_or(0);
            let min = le_u16(data, 10).unwrap_or(0);
            let sec = le_u16(data, 12).unwrap_or(0);
            let ms = le_u16(data, 14).unwrap_or(0);
            Ok((
                format!("{yr:04}-{mo:02}-{day:02}T{hr:02}:{min:02}:{sec:02}.{ms:03}Z"),
                16,
            ))
        }
        TDH_INTYPE_UNICODECHAR => {
            let u = le_u16(data, 0).ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
            let ch = char::from_u32(u as u32).unwrap_or('\u{FFFD}');
            Ok((ch.to_string(), 2))
        }
        TDH_INTYPE_ANSICHAR => {
            let b = *data.first().ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
            Ok(((b as char).to_string(), 1))
        }
        TDH_INTYPE_BINARY | TDH_INTYPE_HEXDUMP => {
            let n = if prop_len > 0 {
                (prop_len as usize).min(data.len())
            } else {
                data.len()
            };
            let mut s = String::with_capacity(2 + n * 2);
            s.push_str("0x");
            for &b in &data[..n] {
                use std::fmt::Write as _;
                let _ = write!(&mut s, "{b:02X}");
            }
            Ok((s, n as u16))
        }
        _ => Err(ERROR_NOT_SUPPORTED),
    }
}

// ---------------------------------------------------------------------------
// Exported TDH APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn TdhLoadManifest(manifest: LPWSTR) -> u32 {
    let Some(win_path) = read_wide_z_opt(manifest, 4096) else {
        return ERROR_INVALID_PARAMETER;
    };
    if win_path.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let host_path = crate::path::to_host(&win_path).unwrap_or_else(|| std::path::PathBuf::from(&win_path));
    if let Ok(xml) = std::fs::read_to_string(&host_path) {
        let parsed = parse_manifest_xml(&xml, &win_path);
        let mut st = tdh_state().lock().unwrap_or_else(|e| e.into_inner());
        for p in parsed {
            st.providers.retain(|existing| existing.guid != p.guid);
            st.providers.push(p);
        }
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn TdhLoadManifestFromBinary(binary: LPWSTR) -> u32 {
    let Some(win_path) = read_wide_z_opt(binary, 4096) else {
        return ERROR_INVALID_PARAMETER;
    };
    if win_path.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn TdhUnloadManifest(manifest: LPWSTR) -> u32 {
    let Some(win_path) = read_wide_z_opt(manifest, 4096) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut st = tdh_state().lock().unwrap_or_else(|e| e.into_inner());
    st.providers
        .retain(|p| !p.source_path.eq_ignore_ascii_case(&win_path));
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn TdhEnumerateProviders(
    buffer: *mut c_void,
    buffer_size: *mut u32,
) -> u32 {
    if buffer_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cap = std::ptr::read_unaligned(buffer_size) as usize;
    if cap > 0 && buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }

    let providers: Vec<(Guid, String)> = {
        let st = tdh_state().lock().unwrap_or_else(|e| e.into_inner());
        st.providers
            .iter()
            .map(|p| (p.guid, p.name.clone()))
            .collect()
    };

    let hdr_sz = std::mem::size_of::<PROVIDER_ENUMERATION_INFO_HEADER>();
    let entry_sz = std::mem::size_of::<TRACE_PROVIDER_INFO>();
    let fixed = hdr_sz + providers.len() * entry_sz;
    let mut blob = vec![0u8; fixed];

    let mut infos = Vec::with_capacity(providers.len());
    for (g, name) in &providers {
        let off = push_wide_z(&mut blob, name);
        infos.push(TRACE_PROVIDER_INFO {
            ProviderGuid: *g,
            SchemaSource: DECODING_SOURCE_XMLFILE,
            ProviderNameOffset: off,
        });
    }

    let needed = blob.len();
    std::ptr::write_unaligned(buffer_size, needed as u32);
    if cap < needed {
        return ERROR_INSUFFICIENT_BUFFER;
    }

    let hdr = PROVIDER_ENUMERATION_INFO_HEADER {
        NumberOfProviders: infos.len() as u32,
        Reserved: 0,
    };
    std::ptr::copy_nonoverlapping(
        &hdr as *const PROVIDER_ENUMERATION_INFO_HEADER as *const u8,
        blob.as_mut_ptr(),
        hdr_sz,
    );
    for (i, info) in infos.iter().enumerate() {
        std::ptr::copy_nonoverlapping(
            info as *const TRACE_PROVIDER_INFO as *const u8,
            blob.as_mut_ptr().add(hdr_sz + i * entry_sz),
            entry_sz,
        );
    }
    std::ptr::copy_nonoverlapping(blob.as_ptr(), buffer as *mut u8, needed);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn TdhGetEventInformation(
    event: *const EVENT_RECORD,
    _tdh_context_count: u32,
    _tdh_context: *const TDH_CONTEXT,
    buffer: *mut c_void,
    buffer_size: *mut u32,
) -> u32 {
    if event.is_null() || buffer_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cap = std::ptr::read_unaligned(buffer_size) as usize;
    if cap > 0 && buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let rec = std::ptr::read_unaligned(event);
    let prov_id = rec.EventHeader.ProviderId;
    let desc = rec.EventHeader.EventDescriptor;

    let blob = {
        let st = tdh_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(prov) = st.providers.iter().find(|p| p.guid == prov_id) else {
            return ERROR_NOT_FOUND;
        };
        let Some(ev) = prov
            .events
            .iter()
            .find(|e| e.descriptor.Id == desc.Id && e.descriptor.Version == desc.Version)
            .or_else(|| prov.events.iter().find(|e| e.descriptor.Id == desc.Id))
        else {
            return ERROR_NOT_FOUND;
        };
        serialize_event_info(prov, ev)
    };

    std::ptr::write_unaligned(buffer_size, blob.len() as u32);
    if cap < blob.len() {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    std::ptr::copy_nonoverlapping(blob.as_ptr(), buffer as *mut u8, blob.len());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn TdhGetManifestEventInformation(
    provider_guid: *const Guid,
    event_descriptor: *const EVENT_DESCRIPTOR,
    buffer: *mut c_void,
    buffer_size: *mut u32,
) -> u32 {
    if provider_guid.is_null() || event_descriptor.is_null() || buffer_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cap = std::ptr::read_unaligned(buffer_size) as usize;
    if cap > 0 && buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let prov_id = std::ptr::read_unaligned(provider_guid);
    let desc = std::ptr::read_unaligned(event_descriptor);

    let blob = {
        let st = tdh_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(prov) = st.providers.iter().find(|p| p.guid == prov_id) else {
            return ERROR_NOT_FOUND;
        };
        let Some(ev) = prov
            .events
            .iter()
            .find(|e| e.descriptor.Id == desc.Id && e.descriptor.Version == desc.Version)
            .or_else(|| prov.events.iter().find(|e| e.descriptor.Id == desc.Id))
        else {
            return ERROR_NOT_FOUND;
        };
        serialize_event_info(prov, ev)
    };

    std::ptr::write_unaligned(buffer_size, blob.len() as u32);
    if cap < blob.len() {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    std::ptr::copy_nonoverlapping(blob.as_ptr(), buffer as *mut u8, blob.len());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn TdhGetPropertySize(
    event: *const EVENT_RECORD,
    _tdh_context_count: u32,
    _tdh_context: *const TDH_CONTEXT,
    property_data_count: u32,
    property_data: *const PROPERTY_DATA_DESCRIPTOR,
    property_size: *mut u32,
) -> u32 {
    if event.is_null() || property_data.is_null() || property_data_count == 0 || property_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let rec = std::ptr::read_unaligned(event);
    let pdesc = std::ptr::read_unaligned(property_data);
    let Some(prop_name) = read_wide_z_opt(pdesc.PropertyName as usize as *const u16, 1024) else {
        return ERROR_INVALID_PARAMETER;
    };
    let user_data = if rec.UserData.is_null() || rec.UserDataLength == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(rec.UserData as *const u8, rec.UserDataLength as usize)
    };
    let ptr_sz = if (rec.EventHeader.Flags & 0x0020) != 0 { 4 } else { 8 };
    match find_property_span(
        &rec.EventHeader.ProviderId,
        &rec.EventHeader.EventDescriptor,
        user_data,
        &prop_name,
        ptr_sz,
    ) {
        Ok((_, len)) => {
            std::ptr::write_unaligned(property_size, len as u32);
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn TdhGetProperty(
    event: *const EVENT_RECORD,
    _tdh_context_count: u32,
    _tdh_context: *const TDH_CONTEXT,
    property_data_count: u32,
    property_data: *const PROPERTY_DATA_DESCRIPTOR,
    buffer_size: u32,
    buffer: *mut u8,
) -> u32 {
    if event.is_null() || property_data.is_null() || property_data_count == 0 || buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let rec = std::ptr::read_unaligned(event);
    let pdesc = std::ptr::read_unaligned(property_data);
    let Some(prop_name) = read_wide_z_opt(pdesc.PropertyName as usize as *const u16, 1024) else {
        return ERROR_INVALID_PARAMETER;
    };
    let user_data = if rec.UserData.is_null() || rec.UserDataLength == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(rec.UserData as *const u8, rec.UserDataLength as usize)
    };
    let ptr_sz = if (rec.EventHeader.Flags & 0x0020) != 0 { 4 } else { 8 };
    match find_property_span(
        &rec.EventHeader.ProviderId,
        &rec.EventHeader.EventDescriptor,
        user_data,
        &prop_name,
        ptr_sz,
    ) {
        Ok((off, len)) => {
            if (buffer_size as usize) < len {
                return ERROR_INSUFFICIENT_BUFFER;
            }
            if len > 0 {
                std::ptr::copy_nonoverlapping(user_data.as_ptr().add(off), buffer, len);
            }
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn TdhGetPropertyOffsetAndSize(
    event: *const EVENT_RECORD,
    _tdh_context_count: u32,
    _tdh_context: *const TDH_CONTEXT,
    property_data_count: u32,
    property_data: *const PROPERTY_DATA_DESCRIPTOR,
    property_offset: *mut u32,
    property_size: *mut u32,
) -> u32 {
    if event.is_null()
        || property_data.is_null()
        || property_data_count == 0
        || property_offset.is_null()
        || property_size.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let rec = std::ptr::read_unaligned(event);
    let pdesc = std::ptr::read_unaligned(property_data);
    let Some(prop_name) = read_wide_z_opt(pdesc.PropertyName as usize as *const u16, 1024) else {
        return ERROR_INVALID_PARAMETER;
    };
    let user_data = if rec.UserData.is_null() || rec.UserDataLength == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(rec.UserData as *const u8, rec.UserDataLength as usize)
    };
    let ptr_sz = if (rec.EventHeader.Flags & 0x0020) != 0 { 4 } else { 8 };
    match find_property_span(
        &rec.EventHeader.ProviderId,
        &rec.EventHeader.EventDescriptor,
        user_data,
        &prop_name,
        ptr_sz,
    ) {
        Ok((off, len)) => {
            std::ptr::write_unaligned(property_offset, off as u32);
            std::ptr::write_unaligned(property_size, len as u32);
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn TdhFormatProperty(
    event_info: *const c_void,
    map_info: *const c_void,
    pointer_size: u32,
    property_in_type: u16,
    property_out_type: u16,
    property_length: u16,
    user_data_length: u16,
    user_data: *const u8,
    buffer_size: *mut u32,
    buffer: LPWSTR,
    user_data_consumed: *mut u16,
) -> u32 {
    use crate::kernel32::guest::{self, OutputBatch, RecordInput};
    // Win11 26100 c155..c206 validates the common arguments and rejects
    // WPP before choosing the mapped or ordinary formatter.
    if event_info.is_null()
        || !matches!(pointer_size, 4 | 8)
        || user_data_length == 0
        || user_data.is_null()
        || buffer_size.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(length) = OutputBatch::capture([(buffer_size as usize, 4)]) else {
        return ERROR_NOACCESS;
    };
    let Some(cap) = length.read_count(0) else {
        return ERROR_NOACCESS;
    };
    if (cap == 0) != buffer.is_null() || user_data_consumed.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    const SOURCE: usize = std::mem::offset_of!(TRACE_EVENT_INFO_HEADER, DecodingSource);
    let Ok(header) = guest::read::<{ SOURCE + 4 }>(event_info.cast()) else {
        return ERROR_NOACCESS;
    };
    if header[SOURCE..] == 2u32.to_le_bytes() {
        return ERROR_NOT_SUPPORTED;
    }
    let result = if map_info.is_null() {
        let mut data = vec![0; user_data_length as usize];
        let Some(input) = RecordInput::new(user_data as usize, data.len()) else {
            return ERROR_NOACCESS;
        };
        if !input.copy(user_data, &mut data) {
            return ERROR_NOACCESS;
        }
        format_tdh_value(pointer_size, property_in_type, property_out_type, property_length, &data)
            .map(|(text, consumed)| {
                let bytes = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
                (bytes, consumed)
            })
    } else {
        map575::format(map_info, property_in_type, user_data_length, user_data)
    };
    let (bytes, consumed) = match result {
        Ok(value) => value,
        Err(code) => return code,
    };
    let needed = (bytes.len() as u32).to_le_bytes();
    if (cap as usize) < bytes.len() {
        return if length.publish([&needed]) {
            ERROR_INSUFFICIENT_BUFFER
        } else {
            ERROR_NOACCESS
        };
    }
    let Some(outputs) = OutputBatch::capture_after(
        Some(length),
        [
            (buffer_size as usize, 4),
            (buffer as usize, bytes.len()),
            (user_data_consumed as usize, 2),
        ],
    ) else {
        return ERROR_NOACCESS;
    };
    if outputs.publish([&needed, &bytes, &consumed.to_le_bytes()]) {
        ERROR_SUCCESS
    } else {
        ERROR_NOACCESS
    }
}

fn collect_provider_fields(
    prov: &ManifestProvider,
    field_type: u32,
    filter_value: Option<u64>,
) -> Vec<ManifestFieldEntry> {
    let list: &[ManifestFieldEntry] = match field_type {
        EVENT_FIELD_TYPE_KEYWORD_INFORMATION => &prov.keywords,
        EVENT_FIELD_TYPE_LEVEL_INFORMATION => &prov.levels,
        EVENT_FIELD_TYPE_CHANNEL_INFORMATION => &prov.channels,
        EVENT_FIELD_TYPE_TASK_INFORMATION => &prov.tasks,
        EVENT_FIELD_TYPE_OPCODE_INFORMATION => &prov.opcodes,
        _ => return Vec::new(),
    };
    match filter_value {
        None => list.to_vec(),
        Some(val) => {
            if field_type == EVENT_FIELD_TYPE_KEYWORD_INFORMATION {
                list.iter()
                    .filter(|e| (e.value & val) != 0)
                    .cloned()
                    .collect()
            } else {
                list.iter().filter(|e| e.value == val).cloned().collect()
            }
        }
    }
}

unsafe fn write_provider_field_array(
    field_type: u32,
    entries: &[ManifestFieldEntry],
    buffer: *mut c_void,
    buffer_size: *mut u32,
) -> u32 {
    if entries.is_empty() {
        return ERROR_NOT_FOUND;
    }
    let cap = std::ptr::read_unaligned(buffer_size) as usize;
    let hdr_sz = std::mem::size_of::<PROVIDER_FIELD_INFOARRAY_HEADER>();
    let item_sz = std::mem::size_of::<PROVIDER_FIELD_INFO>();
    let mut blob = vec![0u8; hdr_sz + entries.len() * item_sz];
    let mut items = Vec::with_capacity(entries.len());
    for e in entries {
        let name_off = push_wide_z(&mut blob, &e.name);
        let desc_off = push_wide_z(&mut blob, &e.description);
        items.push(PROVIDER_FIELD_INFO {
            NameOffset: name_off,
            DescriptionOffset: desc_off,
            Value: e.value,
        });
    }
    let needed = blob.len();
    std::ptr::write_unaligned(buffer_size, needed as u32);
    if cap < needed || buffer.is_null() {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    let hdr = PROVIDER_FIELD_INFOARRAY_HEADER {
        NumberOfElements: items.len() as u32,
        FieldType: field_type,
    };
    std::ptr::copy_nonoverlapping(
        &hdr as *const PROVIDER_FIELD_INFOARRAY_HEADER as *const u8,
        blob.as_mut_ptr(),
        hdr_sz,
    );
    for (i, item) in items.iter().enumerate() {
        std::ptr::copy_nonoverlapping(
            item as *const PROVIDER_FIELD_INFO as *const u8,
            blob.as_mut_ptr().add(hdr_sz + i * item_sz),
            item_sz,
        );
    }
    std::ptr::copy_nonoverlapping(blob.as_ptr(), buffer as *mut u8, needed);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn TdhQueryProviderFieldInformation(
    pguid: *const Guid,
    event_field_value: u64,
    event_field_type: u32,
    buffer: *mut c_void,
    buffer_size: *mut u32,
) -> u32 {
    if pguid.is_null() || buffer_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cap = std::ptr::read_unaligned(buffer_size) as usize;
    if cap > 0 && buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let g = std::ptr::read_unaligned(pguid);
    let entries = {
        let st = tdh_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(prov) = st.providers.iter().find(|p| p.guid == g) else {
            return ERROR_NOT_FOUND;
        };
        collect_provider_fields(prov, event_field_type, Some(event_field_value))
    };
    write_provider_field_array(event_field_type, &entries, buffer, buffer_size)
}

pub unsafe extern "win64" fn TdhEnumerateProviderFieldInformation(
    pguid: *const Guid,
    event_field_type: u32,
    buffer: *mut c_void,
    buffer_size: *mut u32,
) -> u32 {
    if pguid.is_null() || buffer_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cap = std::ptr::read_unaligned(buffer_size) as usize;
    if cap > 0 && buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let g = std::ptr::read_unaligned(pguid);
    let entries = {
        let st = tdh_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(prov) = st.providers.iter().find(|p| p.guid == g) else {
            return ERROR_NOT_FOUND;
        };
        collect_provider_fields(prov, event_field_type, None)
    };
    write_provider_field_array(event_field_type, &entries, buffer, buffer_size)
}

pub unsafe extern "win64" fn TdhEnumerateManifestProviderEvents(
    provider_guid: *const Guid,
    buffer: *mut c_void,
    buffer_size: *mut u32,
) -> u32 {
    if provider_guid.is_null() || buffer_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cap = std::ptr::read_unaligned(buffer_size) as usize;
    if cap > 0 && buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let g = std::ptr::read_unaligned(provider_guid);
    let descs: Vec<EVENT_DESCRIPTOR> = {
        let st = tdh_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(prov) = st.providers.iter().find(|p| p.guid == g) else {
            return ERROR_NOT_FOUND;
        };
        prov.events.iter().map(|e| e.descriptor).collect()
    };
    let hdr_sz = std::mem::size_of::<PROVIDER_EVENT_INFO_HEADER>();
    let desc_sz = std::mem::size_of::<EVENT_DESCRIPTOR>();
    let needed = hdr_sz + descs.len() * desc_sz;
    std::ptr::write_unaligned(buffer_size, needed as u32);
    if cap < needed || buffer.is_null() {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    let hdr = PROVIDER_EVENT_INFO_HEADER {
        NumberOfEvents: descs.len() as u32,
        Reserved: 0,
    };
    std::ptr::copy_nonoverlapping(
        &hdr as *const PROVIDER_EVENT_INFO_HEADER as *const u8,
        buffer as *mut u8,
        hdr_sz,
    );
    for (i, d) in descs.iter().enumerate() {
        std::ptr::copy_nonoverlapping(
            d as *const EVENT_DESCRIPTOR as *const u8,
            (buffer as *mut u8).add(hdr_sz + i * desc_sz),
            desc_sz,
        );
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn TdhOpenDecodingHandle(handle: *mut HANDLE) -> u32 {
    if handle.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let h = NEXT_DECODING_HANDLE.fetch_add(4, Ordering::Relaxed);
    let mut st = tdh_state().lock().unwrap_or_else(|e| e.into_inner());
    st.decoding_handles.insert(h, Vec::new());
    std::ptr::write_unaligned(handle, h as HANDLE);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn TdhCloseDecodingHandle(handle: HANDLE) -> u32 {
    if handle.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    let mut st = tdh_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.decoding_handles.remove(&(handle as usize)).is_some() {
        ERROR_SUCCESS
    } else {
        ERROR_INVALID_HANDLE
    }
}

pub unsafe extern "win64" fn TdhSetDecodingParameter(
    handle: HANDLE,
    param: *const TDH_CONTEXT,
) -> u32 {
    if handle.is_null() || param.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let ctx = std::ptr::read_unaligned(param);
    let mut st = tdh_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(list) = st.decoding_handles.get_mut(&(handle as usize)) else {
        return ERROR_INVALID_HANDLE;
    };
    list.retain(|c| c.ParameterType != ctx.ParameterType);
    list.push(ctx);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn TdhGetDecodingParameter(
    handle: HANDLE,
    param: *mut TDH_CONTEXT,
) -> u32 {
    if handle.is_null() || param.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let wanted = std::ptr::read_unaligned(param).ParameterType;
    let st = tdh_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(list) = st.decoding_handles.get(&(handle as usize)) else {
        return ERROR_INVALID_HANDLE;
    };
    if let Some(found) = list.iter().find(|c| c.ParameterType == wanted) {
        std::ptr::write_unaligned(param, *found);
        ERROR_SUCCESS
    } else {
        ERROR_NOT_FOUND
    }
}

pub unsafe extern "win64" fn TdhGetEventMapInformation(
    event: *const EVENT_RECORD,
    map_name: LPWSTR,
    buffer: *mut c_void,
    buffer_size: *mut u32,
) -> u32 {
    if event.is_null() || map_name.is_null() || buffer_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    map575::copy_map(event, map_name, buffer, buffer_size)
}

pub unsafe extern "win64" fn TdhCreatePayloadFilter(
    _provider_guid: *const Guid,
    _event_descriptor: *const EVENT_DESCRIPTOR,
    _event_match_any: u8,
    _payload_predicate_count: u32,
    _payload_predicates: *const c_void,
    payload_filter: *mut *mut c_void,
) -> u32 {
    if payload_filter.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(payload_filter, std::ptr::null_mut());
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn TdhDeletePayloadFilter(payload_filter: *mut *mut c_void) -> u32 {
    if payload_filter.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(payload_filter, std::ptr::null_mut());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn TdhAggregatePayloadFilters(
    _count: u32,
    _filters: *const *mut c_void,
    _match_all: *const u8,
    _descriptor: *mut c_void,
) -> u32 {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn TdhCleanupPayloadEventFilterDescriptor(
    _descriptor: *mut c_void,
) -> u32 {
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn TdhApplyPayloadFilter(
    _filter: *mut c_void,
    _event: *const EVENT_RECORD,
    _matched: *mut u8,
) -> u32 {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn TdhValidatePayloadFilter(
    _filter: *mut c_void,
    _size: u32,
) -> u32 {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn TdhEnumerateProviderFilters(
    _guid: *const Guid,
    _tdh_context_count: u32,
    _tdh_context: *const TDH_CONTEXT,
    _filter_count: *mut u32,
    _buffer: *mut *mut c_void,
    _buffer_size: *mut u32,
) -> u32 {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn TdhGetAllEventsInformation(
    _event: *const EVENT_RECORD,
    _tdh_context_count: u32,
    _tdh_context: *const TDH_CONTEXT,
    _index: *mut u32,
    _size: *mut u32,
    _buffer: *mut *mut c_void,
) -> u32 {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn TdhGetWppMessage(
    _handle: HANDLE,
    _event: *const EVENT_RECORD,
    _buf_size: *mut u32,
    _buf: *mut u8,
) -> u32 {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn TdhGetWppProperty(
    _handle: HANDLE,
    _event: *const EVENT_RECORD,
    _prop_name: LPWSTR,
    _buf_size: *mut u32,
    _buf: *mut u8,
) -> u32 {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn TdhEnumerateRemoteWBEMProviders(
    _server: LPWSTR,
    _buffer: *mut c_void,
    _buffer_size: *mut u32,
) -> u32 {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn TdhEnumerateRemoteWBEMProviderFieldInformation(
    _server: LPWSTR,
    _pguid: *const Guid,
    _field_type: u32,
    _buffer: *mut c_void,
    _buffer_size: *mut u32,
) -> u32 {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn TdhQueryRemoteWBEMProviderFieldInformation(
    _server: LPWSTR,
    _pguid: *const Guid,
    _field_value: u64,
    _field_type: u32,
    _buffer: *mut c_void,
    _buffer_size: *mut u32,
) -> u32 {
    ERROR_NOT_SUPPORTED
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::guid;
    use crate::strings::{read_wide_z, to_wide_z};

    #[test]
    fn enumerate_providers_matches_wine_conformance() {
        unsafe {
            assert_eq!(
                TdhEnumerateProviders(std::ptr::null_mut(), std::ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );
            let mut size = 1u32;
            assert_eq!(
                TdhEnumerateProviders(std::ptr::null_mut(), &mut size),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(size, 1);

            size = 0;
            assert_eq!(
                TdhEnumerateProviders(std::ptr::null_mut(), &mut size),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert!(size >= std::mem::size_of::<PROVIDER_ENUMERATION_INFO_HEADER>() as u32);

            let mut buf = vec![0u8; size as usize];
            let mut size2 = 1u32;
            assert_eq!(
                TdhEnumerateProviders(buf.as_mut_ptr() as *mut c_void, &mut size2),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(size2, size);

            assert_eq!(
                TdhEnumerateProviders(buf.as_mut_ptr() as *mut c_void, &mut size2),
                ERROR_SUCCESS
            );
            assert_eq!(size2, size);
        }
    }

    #[test]
    fn manifest_load_event_info_property_and_fields_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("tdh_test_{}.man", std::process::id()));
        let xml = r#"
<instrumentationManifest>
  <instrumentation>
    <events>
      <provider name="Test-Tdh-Provider" guid="{A1B2C3D4-1122-3344-5566-778899AABBCC}">
        <levels>
          <level name="CustomInfo" value="16" message="$(string.lvl_info)"/>
        </levels>
        <keywords>
          <keyword name="Perf" mask="0x1" message="$(string.kw_perf)"/>
        </keywords>
        <templates>
          <template tid="T_Sample">
            <data name="Code" inType="win:UInt32"/>
            <data name="Label" inType="win:UnicodeString"/>
          </template>
        </templates>
        <events>
          <event value="42" version="1" symbol="SampleEvt" level="CustomInfo" keywords="Perf" template="T_Sample" message="$(string.evt_msg)"/>
        </events>
      </provider>
    </events>
  </instrumentation>
  <localization>
    <resources>
      <stringTable>
        <string id="lvl_info" value="Custom Information"/>
        <string id="kw_perf" value="Performance"/>
        <string id="evt_msg" value="Sample event occurred"/>
      </stringTable>
    </resources>
  </localization>
</instrumentationManifest>
"#;
        std::fs::write(&tmp, xml).unwrap();
        let wpath = to_wide_z(tmp.to_str().unwrap());

        unsafe {
            assert_eq!(TdhLoadManifest(wpath.as_ptr() as *mut u16), ERROR_SUCCESS);

            // Build EVENT_RECORD with payload: u32(0x1234) + UTF-16 "ok\0"
            let mut payload = Vec::new();
            payload.extend_from_slice(&0x1234u32.to_le_bytes());
            for u in to_wide_z("ok") {
                payload.extend_from_slice(&u.to_le_bytes());
            }
            let prov_guid = guid("a1b2c3d4-1122-3344-5566-778899aabbcc");
            let mut rec = EVENT_RECORD {
                EventHeader: EVENT_HEADER::default(),
                BufferContext: ETW_BUFFER_CONTEXT::default(),
                ExtendedDataCount: 0,
                UserDataLength: payload.len() as u16,
                ExtendedData: std::ptr::null_mut(),
                UserData: payload.as_mut_ptr() as *mut c_void,
                UserContext: std::ptr::null_mut(),
            };
            rec.EventHeader.ProviderId = prov_guid;
            rec.EventHeader.EventDescriptor.Id = 42;
            rec.EventHeader.EventDescriptor.Version = 1;

            // TdhGetEventInformation
            let mut sz = 0u32;
            assert_eq!(
                TdhGetEventInformation(&rec, 0, std::ptr::null(), std::ptr::null_mut(), &mut sz),
                ERROR_INSUFFICIENT_BUFFER
            );
            let mut info_buf = vec![0u8; sz as usize];
            assert_eq!(
                TdhGetEventInformation(
                    &rec,
                    0,
                    std::ptr::null(),
                    info_buf.as_mut_ptr() as *mut c_void,
                    &mut sz
                ),
                ERROR_SUCCESS
            );
            let hdr = std::ptr::read_unaligned(info_buf.as_ptr() as *const TRACE_EVENT_INFO_HEADER);
            assert_eq!(hdr.PropertyCount, 2);
            let pname = read_wide_z(
                info_buf.as_ptr().add(hdr.ProviderNameOffset as usize) as *const u16,
                128,
            );
            assert_eq!(pname, "Test-Tdh-Provider");

            // TdhGetPropertySize & TdhGetProperty
            let prop_w = to_wide_z("Label");
            let desc = PROPERTY_DATA_DESCRIPTOR {
                PropertyName: prop_w.as_ptr() as usize as u64,
                ArrayIndex: u32::MAX,
                Reserved: 0,
            };
            let mut prop_sz = 0u32;
            assert_eq!(
                TdhGetPropertySize(&rec, 0, std::ptr::null(), 1, &desc, &mut prop_sz),
                ERROR_SUCCESS
            );
            assert_eq!(prop_sz, 6); // "ok\0" in UTF-16LE
            let mut prop_buf = vec![0u8; prop_sz as usize];
            assert_eq!(
                TdhGetProperty(&rec, 0, std::ptr::null(), 1, &desc, prop_sz, prop_buf.as_mut_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(prop_buf.as_ptr() as *const u16, 16), "ok");

            // TdhQueryProviderFieldInformation
            let mut fsz = 0u32;
            assert_eq!(
                TdhQueryProviderFieldInformation(
                    &prov_guid,
                    16,
                    EVENT_FIELD_TYPE_LEVEL_INFORMATION,
                    std::ptr::null_mut(),
                    &mut fsz
                ),
                ERROR_INSUFFICIENT_BUFFER
            );
            let mut fbuf = vec![0u8; fsz as usize];
            assert_eq!(
                TdhQueryProviderFieldInformation(
                    &prov_guid,
                    16,
                    EVENT_FIELD_TYPE_LEVEL_INFORMATION,
                    fbuf.as_mut_ptr() as *mut c_void,
                    &mut fsz
                ),
                ERROR_SUCCESS
            );
            let fhdr =
                std::ptr::read_unaligned(fbuf.as_ptr() as *const PROVIDER_FIELD_INFOARRAY_HEADER);
            assert_eq!(fhdr.NumberOfElements, 1);

            assert_eq!(TdhUnloadManifest(wpath.as_ptr() as *mut u16), ERROR_SUCCESS);
        }

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn format_property_and_decoding_handles() {
        unsafe {
            let info = TRACE_EVENT_INFO_HEADER::default();
            let val_u32 = 42u32.to_le_bytes();
            let mut buf = [0u16; 32];
            let mut bsz = (buf.len() * 2) as u32;
            let mut consumed = 0u16;
            assert_eq!(
                TdhFormatProperty(
                    std::ptr::addr_of!(info).cast(),
                    std::ptr::null(),
                    8,
                    TDH_INTYPE_UINT32,
                    TDH_OUTTYPE_NULL,
                    4,
                    4,
                    val_u32.as_ptr(),
                    &mut bsz,
                    buf.as_mut_ptr(),
                    &mut consumed
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(buf.as_ptr(), 32), "42");
            assert_eq!(consumed, 4);

            // HexInt64 formatting
            let val_u64 = 0xDEAD_BEEFu64.to_le_bytes();
            bsz = (buf.len() * 2) as u32;
            assert_eq!(
                TdhFormatProperty(
                    std::ptr::addr_of!(info).cast(),
                    std::ptr::null(),
                    8,
                    TDH_INTYPE_HEXINT64,
                    TDH_OUTTYPE_NULL,
                    8,
                    8,
                    val_u64.as_ptr(),
                    &mut bsz,
                    buf.as_mut_ptr(),
                    &mut consumed
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(buf.as_ptr(), 32), "0xDEADBEEF");
            assert_eq!(consumed, 8);

            // Decoding handle lifecycle
            let mut h: HANDLE = std::ptr::null_mut();
            assert_eq!(TdhOpenDecodingHandle(&mut h), ERROR_SUCCESS);
            let ctx = TDH_CONTEXT {
                ParameterValue: 0x1234,
                ParameterType: 1,
                ParameterSize: 0,
            };
            assert_eq!(TdhSetDecodingParameter(h, &ctx), ERROR_SUCCESS);
            let mut out = TDH_CONTEXT {
                ParameterValue: 0,
                ParameterType: 1,
                ParameterSize: 0,
            };
            assert_eq!(TdhGetDecodingParameter(h, &mut out), ERROR_SUCCESS);
            assert_eq!(out.ParameterValue, 0x1234);
            assert_eq!(TdhCloseDecodingHandle(h), ERROR_SUCCESS);
        }
    }
}
