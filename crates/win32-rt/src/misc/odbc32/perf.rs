// Win32 Extensible Performance Counter provider for `odbc32.dll`.
// Contracts from Windows SDK winperf.h (PM_OPEN_PROC, PM_COLLECT_PROC,
// PM_CLOSE_PROC, PERF_OBJECT_TYPE, PERF_COUNTER_DEFINITION,
// PERF_INSTANCE_DEFINITION, PERF_COUNTER_BLOCK) and Microsoft Learn
// "ODBC Connection Pooling Performance Counters".

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use crate::advapi32::registry_dword;
use crate::kernel32::time::{QueryPerformanceCounter, QueryPerformanceFrequency};
use crate::strings::{read_wide_units_z, to_wide_z};
use crate::types::err::{
    ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA,
    ERROR_SUCCESS,
};
use crate::types::LPCWSTR;

use super::{odbc_state, OdbcHandle};

const PERF_NO_UNIQUE_ID: i32 = -1;
const PERF_DETAIL_NOVICE: u32 = 100;
const PERF_COUNTER_RAWCOUNT: u32 = 0x0001_0000;
const PERF_COUNTER_COUNTER: u32 = 0x1041_0400;

pub(super) const PERF_REG_SUBKEY: &str = r"SYSTEM\CurrentControlSet\Services\ODBC\Performance";
const NUM_COUNTERS: usize = 6;
const MAX_COUNTER_OFFSET: u32 = (NUM_COUNTERS as u32) * 2;

// Microsoft Learn "ODBC Connection Pooling Performance Counters":
//   0: Hard Connects per second     (PERF_COUNTER_COUNTER)
//   1: Soft Connects per second     (PERF_COUNTER_COUNTER)
//   2: Hard Disconnects per second  (PERF_COUNTER_COUNTER)
//   3: Soft Disconnects per second  (PERF_COUNTER_COUNTER)
//   4: Connections Currently Active (PERF_COUNTER_RAWCOUNT)
//   5: Connections Currently Free   (PERF_COUNTER_RAWCOUNT)
const COUNTER_TYPES: [u32; NUM_COUNTERS] = [
    PERF_COUNTER_COUNTER,
    PERF_COUNTER_COUNTER,
    PERF_COUNTER_COUNTER,
    PERF_COUNTER_COUNTER,
    PERF_COUNTER_RAWCOUNT,
    PERF_COUNTER_RAWCOUNT,
];

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(super) struct PERF_OBJECT_TYPE {
    pub TotalByteLength: u32,
    pub DefinitionLength: u32,
    pub HeaderLength: u32,
    pub ObjectNameTitleIndex: u32,
    pub ObjectNameTitle: u32,
    pub ObjectHelpTitleIndex: u32,
    pub ObjectHelpTitle: u32,
    pub DetailLevel: u32,
    pub NumCounters: u32,
    pub DefaultCounter: i32,
    pub NumInstances: i32,
    pub CodePage: u32,
    pub PerfTime: i64,
    pub PerfFreq: i64,
}
const _: () = assert!(std::mem::size_of::<PERF_OBJECT_TYPE>() == 64);

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(super) struct PERF_COUNTER_DEFINITION {
    pub ByteLength: u32,
    pub CounterNameTitleIndex: u32,
    pub CounterNameTitle: u32,
    pub CounterHelpTitleIndex: u32,
    pub CounterHelpTitle: u32,
    pub DefaultScale: i32,
    pub DetailLevel: u32,
    pub CounterType: u32,
    pub CounterSize: u32,
    pub CounterOffset: u32,
}
const _: () = assert!(std::mem::size_of::<PERF_COUNTER_DEFINITION>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(super) struct PERF_INSTANCE_DEFINITION {
    pub ByteLength: u32,
    pub ParentObjectTitleIndex: u32,
    pub ParentObjectInstance: u32,
    pub UniqueID: i32,
    pub NameOffset: u32,
    pub NameLength: u32,
}
const _: () = assert!(std::mem::size_of::<PERF_INSTANCE_DEFINITION>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct OdbcPerfCounterBlock {
    byte_length: u32,
    hard_connects: u32,
    soft_connects: u32,
    hard_disconnects: u32,
    soft_disconnects: u32,
    active_connections: u32,
    free_connections: u32,
    _pad8: u32,
}
const _: () = assert!(std::mem::size_of::<OdbcPerfCounterBlock>() == 32);

pub(super) const PERF_DEFINITION_BYTES: usize =
    std::mem::size_of::<PERF_OBJECT_TYPE>() + NUM_COUNTERS * std::mem::size_of::<PERF_COUNTER_DEFINITION>();
const _: () = assert!(PERF_DEFINITION_BYTES == 304);
const _: () = assert!(PERF_DEFINITION_BYTES % 8 == 0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PerfIndices {
    first_counter: u32,
    first_help: u32,
}

struct PerfSession {
    open_count: u32,
    indices: Option<PerfIndices>,
}

static SESSION: Mutex<PerfSession> = Mutex::new(PerfSession {
    open_count: 0,
    indices: None,
});

static HARD_CONNECTS: AtomicU32 = AtomicU32::new(0);
static HARD_DISCONNECTS: AtomicU32 = AtomicU32::new(0);

pub(super) fn record_connect() {
    HARD_CONNECTS.fetch_add(1, Ordering::Relaxed);
}

pub(super) fn record_disconnect() {
    HARD_DISCONNECTS.fetch_add(1, Ordering::Relaxed);
}

fn load_configured_indices() -> Result<PerfIndices, u32> {
    let first_counter = match registry_dword(true, PERF_REG_SUBKEY, "First Counter")? {
        Some(v) => v,
        None => return Err(ERROR_FILE_NOT_FOUND),
    };
    let first_help = match registry_dword(true, PERF_REG_SUBKEY, "First Help")? {
        Some(v) => v,
        None => return Err(ERROR_FILE_NOT_FOUND),
    };
    let Some(min_last_counter) = first_counter.checked_add(MAX_COUNTER_OFFSET) else {
        return Err(ERROR_INVALID_DATA);
    };
    let Some(min_last_help) = first_help.checked_add(MAX_COUNTER_OFFSET) else {
        return Err(ERROR_INVALID_DATA);
    };
    if first_counter == 0 || first_help == 0 {
        return Err(ERROR_INVALID_DATA);
    }
    if let Some(last_counter) = registry_dword(true, PERF_REG_SUBKEY, "Last Counter")? {
        if last_counter < min_last_counter {
            return Err(ERROR_INVALID_DATA);
        }
    }
    if let Some(last_help) = registry_dword(true, PERF_REG_SUBKEY, "Last Help")? {
        if last_help < min_last_help {
            return Err(ERROR_INVALID_DATA);
        }
    }
    Ok(PerfIndices {
        first_counter,
        first_help,
    })
}

pub(super) fn open(_device_names: LPCWSTR) -> u32 {
    let indices = match load_configured_indices() {
        Ok(idx) => idx,
        Err(err) => return err,
    };
    let mut sess = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    sess.indices = Some(indices);
    sess.open_count = sess.open_count.saturating_add(1);
    ERROR_SUCCESS
}

pub(super) fn close() -> u32 {
    let mut sess = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    sess.open_count = sess.open_count.saturating_sub(1);
    if sess.open_count == 0 {
        sess.indices = None;
    }
    ERROR_SUCCESS
}

unsafe fn query_wants_odbc_object(value_name: LPCWSTR, object_index: u32) -> bool {
    if value_name.is_null() {
        return true;
    }
    let units = read_wide_units_z(value_name, 4096);
    let text = String::from_utf16_lossy(&units);
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("Global") {
        return true;
    }
    if trimmed.eq_ignore_ascii_case("Costly") {
        return false;
    }
    if trimmed
        .split_whitespace()
        .next()
        .is_some_and(|w| w.eq_ignore_ascii_case("Foreign"))
    {
        return false;
    }
    trimmed
        .split_whitespace()
        .filter_map(|tok| tok.parse::<u32>().ok())
        .any(|idx| idx == object_index)
}

fn live_active_connections() -> u32 {
    let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut active = 0u32;
    for handle in st.handles.values() {
        if let OdbcHandle::Dbc(dbc) = handle {
            if dbc.connected {
                active = active.saturating_add(1);
            }
        }
    }
    active
}

fn current_process_instance_name() -> String {
    if let Some(cfg) = crate::process::try_config() {
        if let Some(file) = cfg
            .exe_path
            .rsplit(['\\', '/'])
            .next()
            .filter(|s| !s.is_empty())
        {
            let stem = if let Some(dot) = file.rfind('.') {
                if file[dot..].eq_ignore_ascii_case(".exe") {
                    &file[..dot]
                } else {
                    file
                }
            } else {
                file
            };
            if !stem.is_empty() {
                return stem.to_string();
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(stem) = exe.file_stem().map(|s| s.to_string_lossy().into_owned()) {
            if !stem.is_empty() {
                return stem;
            }
        }
    }
    "process".to_string()
}

unsafe fn write_struct_bytes<T>(dst: *mut u8, value: &T) -> *mut u8 {
    let len = std::mem::size_of::<T>();
    std::ptr::copy_nonoverlapping((value as *const T) as *const u8, dst, len);
    dst.add(len)
}

pub(super) unsafe fn collect(
    value_name: LPCWSTR,
    lpp_data: *mut *mut c_void,
    lpcb_total_bytes: *mut u32,
    lp_num_object_types: *mut u32,
) -> u32 {
    if lpp_data.is_null() || lpcb_total_bytes.is_null() || lp_num_object_types.is_null() {
        return ERROR_INVALID_PARAMETER;
    }

    let indices = {
        let sess = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        if sess.open_count == 0 {
            None
        } else {
            sess.indices
        }
    };
    let Some(indices) = indices else {
        std::ptr::write_unaligned(lpcb_total_bytes, 0);
        std::ptr::write_unaligned(lp_num_object_types, 0);
        return ERROR_SUCCESS;
    };

    if !query_wants_odbc_object(value_name, indices.first_counter) {
        std::ptr::write_unaligned(lpcb_total_bytes, 0);
        std::ptr::write_unaligned(lp_num_object_types, 0);
        return ERROR_SUCCESS;
    }

    let out_ptr = std::ptr::read_unaligned(lpp_data);
    let capacity = std::ptr::read_unaligned(lpcb_total_bytes) as usize;
    if out_ptr.is_null() {
        std::ptr::write_unaligned(lpcb_total_bytes, 0);
        std::ptr::write_unaligned(lp_num_object_types, 0);
        return ERROR_INVALID_PARAMETER;
    }

    let inst_name_wide = to_wide_z(&current_process_instance_name());
    let name_bytes = inst_name_wide.len() * std::mem::size_of::<u16>();
    let inst_hdr_bytes = std::mem::size_of::<PERF_INSTANCE_DEFINITION>();
    let raw_inst_bytes = inst_hdr_bytes + name_bytes;
    let inst_byte_len = (raw_inst_bytes + 7) & !7;
    let pad_bytes = inst_byte_len - raw_inst_bytes;
    let total_bytes =
        PERF_DEFINITION_BYTES + inst_byte_len + std::mem::size_of::<OdbcPerfCounterBlock>();

    if capacity < total_bytes {
        std::ptr::write_unaligned(lpcb_total_bytes, 0);
        std::ptr::write_unaligned(lp_num_object_types, 0);
        return ERROR_MORE_DATA;
    }

    let mut perf_time = 0i64;
    let mut perf_freq = 0i64;
    QueryPerformanceCounter(&mut perf_time);
    QueryPerformanceFrequency(&mut perf_freq);

    let active_connections = live_active_connections();

    let obj = PERF_OBJECT_TYPE {
        TotalByteLength: total_bytes as u32,
        DefinitionLength: PERF_DEFINITION_BYTES as u32,
        HeaderLength: std::mem::size_of::<PERF_OBJECT_TYPE>() as u32,
        ObjectNameTitleIndex: indices.first_counter,
        ObjectNameTitle: 0,
        ObjectHelpTitleIndex: indices.first_help,
        ObjectHelpTitle: 0,
        DetailLevel: PERF_DETAIL_NOVICE,
        NumCounters: NUM_COUNTERS as u32,
        DefaultCounter: 4, // Connections Currently Active
        NumInstances: 1,
        CodePage: 0, // UTF-16LE instance name
        PerfTime: perf_time,
        PerfFreq: perf_freq,
    };

    let mut cur = write_struct_bytes(out_ptr as *mut u8, &obj);
    for (i, &counter_type) in COUNTER_TYPES.iter().enumerate() {
        let offset = ((i + 1) * 2) as u32;
        let def = PERF_COUNTER_DEFINITION {
            ByteLength: std::mem::size_of::<PERF_COUNTER_DEFINITION>() as u32,
            CounterNameTitleIndex: indices.first_counter + offset,
            CounterNameTitle: 0,
            CounterHelpTitleIndex: indices.first_help + offset,
            CounterHelpTitle: 0,
            DefaultScale: 0,
            DetailLevel: PERF_DETAIL_NOVICE,
            CounterType: counter_type,
            CounterSize: std::mem::size_of::<u32>() as u32,
            CounterOffset: (4 + i * 4) as u32,
        };
        cur = write_struct_bytes(cur, &def);
    }

    let inst = PERF_INSTANCE_DEFINITION {
        ByteLength: inst_byte_len as u32,
        ParentObjectTitleIndex: 0,
        ParentObjectInstance: 0,
        UniqueID: PERF_NO_UNIQUE_ID,
        NameOffset: inst_hdr_bytes as u32,
        NameLength: name_bytes as u32,
    };
    cur = write_struct_bytes(cur, &inst);
    for &unit in &inst_name_wide {
        let bytes = unit.to_le_bytes();
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), cur, 2);
        cur = cur.add(2);
    }
    if pad_bytes > 0 {
        std::ptr::write_bytes(cur, 0, pad_bytes);
        cur = cur.add(pad_bytes);
    }

    // Without connection pooling, soft connects/disconnects and idle pooled
    // ("free") connections are accurately 0.
    let block = OdbcPerfCounterBlock {
        byte_length: std::mem::size_of::<OdbcPerfCounterBlock>() as u32,
        hard_connects: HARD_CONNECTS.load(Ordering::Relaxed),
        soft_connects: 0,
        hard_disconnects: HARD_DISCONNECTS.load(Ordering::Relaxed),
        soft_disconnects: 0,
        active_connections,
        free_connections: 0,
        _pad8: 0,
    };
    let end = write_struct_bytes(cur, &block);

    std::ptr::write_unaligned(lpp_data, end as *mut c_void);
    std::ptr::write_unaligned(lpcb_total_bytes, total_bytes as u32);
    std::ptr::write_unaligned(lp_num_object_types, 1);
    ERROR_SUCCESS
}
