//! CLR performance counter provider (`mscoree.dll!OpenCtrs`, `CollectCtrs`, `CloseCtrs`).
//!
//! Implements the Windows Performance Data Helper (`winperf.h`) `PM_OPEN_PROC`,
//! `PM_COLLECT_PROC`, and `PM_CLOSE_PROC` callbacks on Win64. Reads counter title
//! offsets from the guest registry (`HKLM\SYSTEM\CurrentControlSet\Services\.NETFramework\Performance`)
//! and reports live runtime metrics from the embedded CLR VM (`crate::misc::clr::vm`).

use crate::advapi32::RegGetValueW;
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::kernel32::time::{QueryPerformanceCounter, QueryPerformanceFrequency};
use crate::misc::clr::vm::lock_vm;
use crate::strings::to_wide_z;
use crate::types::*;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
const PERF_DETAIL_NOVICE: u32 = 100;
const PERF_NO_INSTANCES: i32 = -1;
const PERF_COUNTER_RAWCOUNT: u32 = 0x0001_0000;

const DEFAULT_FIRST_COUNTER: u32 = 2000;
const DEFAULT_FIRST_HELP: u32 = 2001;
const NUM_COUNTERS: u32 = 3;

const PERF_SUBKEY: &str = r"SYSTEM\CurrentControlSet\Services\.NETFramework\Performance";

/// Win64 `PERF_OBJECT_TYPE` (`winperf.h`): `ObjectNameTitle` and `ObjectHelpTitle`
/// are 32-bit `DWORD` offsets under `_WIN64` (total 64 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct PerfObjectType {
    total_byte_length: u32,
    definition_length: u32,
    header_length: u32,
    object_name_title_index: u32,
    object_name_title: u32,
    object_help_title_index: u32,
    object_help_title: u32,
    detail_level: u32,
    num_counters: u32,
    default_counter: i32,
    num_instances: i32,
    code_page: u32,
    perf_time: i64,
    perf_freq: i64,
}

/// Win64 `PERF_COUNTER_DEFINITION` (`winperf.h`): `CounterNameTitle` and
/// `CounterHelpTitle` are 32-bit `DWORD` offsets under `_WIN64` (total 40 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct PerfCounterDefinition {
    byte_length: u32,
    counter_name_title_index: u32,
    counter_name_title: u32,
    counter_help_title_index: u32,
    counter_help_title: u32,
    default_scale: i32,
    detail_level: u32,
    counter_type: u32,
    counter_size: u32,
    counter_offset: u32,
}

/// `PERF_COUNTER_BLOCK` followed by 3 `u32` raw counters (16 bytes, 8-byte aligned).
#[repr(C)]
#[derive(Clone, Copy)]
struct ClrCounterData {
    byte_length: u32,
    assemblies_loaded: u32,
    domains_count: u32,
    runtime_started: u32,
}

const _: () = assert!(size_of::<PerfObjectType>() == 64);
const _: () = assert!(offset_of!(PerfObjectType, perf_time) == 48);
const _: () = assert!(offset_of!(PerfObjectType, perf_freq) == 56);
const _: () = assert!(size_of::<PerfCounterDefinition>() == 40);
const _: () = assert!(offset_of!(PerfCounterDefinition, counter_offset) == 36);
const _: () = assert!(size_of::<ClrCounterData>() == 16);

const DEFINITION_LENGTH: usize =
    size_of::<PerfObjectType>() + (NUM_COUNTERS as usize) * size_of::<PerfCounterDefinition>();
const TOTAL_BLOCK_LENGTH: usize = DEFINITION_LENGTH + size_of::<ClrCounterData>();
const _: () = assert!(TOTAL_BLOCK_LENGTH == 200);
const _: () = assert!(TOTAL_BLOCK_LENGTH % 8 == 0);

static OPEN_REFS: AtomicU32 = AtomicU32::new(0);
static FIRST_COUNTER: AtomicU32 = AtomicU32::new(DEFAULT_FIRST_COUNTER);
static FIRST_HELP: AtomicU32 = AtomicU32::new(DEFAULT_FIRST_HELP);

unsafe fn read_perf_dword(value_name: &str) -> Option<u32> {
    let sub = to_wide_z(PERF_SUBKEY);
    let val = to_wide_z(value_name);
    let mut out = 0u32;
    let mut size = size_of::<u32>() as u32;
    let rc = RegGetValueW(
        HKEY_LOCAL_MACHINE,
        sub.as_ptr(),
        val.as_ptr(),
        RRF_RT_REG_DWORD,
        null_mut(),
        (&raw mut out).cast(),
        &raw mut size,
    );
    if rc == err::ERROR_SUCCESS && size == 4 {
        Some(out)
    } else {
        None
    }
}

unsafe fn refresh_title_bases() -> (u32, u32) {
    let counter = read_perf_dword("First Counter").unwrap_or(DEFAULT_FIRST_COUNTER);
    let help = read_perf_dword("First Help").unwrap_or(DEFAULT_FIRST_HELP);
    FIRST_COUNTER.store(counter, Ordering::Release);
    FIRST_HELP.store(help, Ordering::Release);
    (counter, help)
}

fn query_wants_object(query: &str, object_index: u32) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("Global")
        || trimmed.eq_ignore_ascii_case("Costly")
    {
        return true;
    }
    let mut parts = trimmed.split_ascii_whitespace();
    if let Some(first) = parts.next() {
        if first.eq_ignore_ascii_case("Foreign") {
            return false;
        }
        if first.parse::<u32>() == Ok(object_index) {
            return true;
        }
    }
    parts.any(|tok| tok.parse::<u32>() == Ok(object_index))
}

fn regions_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    let Some(a_end) = a.0.checked_add(a.1) else {
        return true;
    };
    let Some(b_end) = b.0.checked_add(b.1) else {
        return true;
    };
    a.0 < b_end && b.0 < a_end
}

pub unsafe extern "win64" fn OpenCtrs(device_names: LPCWSTR) -> u32 {
    if !device_names.is_null() && read_terminated_text(device_names as usize, true, 4096).is_err() {
        return err::ERROR_INVALID_PARAMETER;
    }
    refresh_title_bases();
    OPEN_REFS.fetch_add(1, Ordering::AcqRel);
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn CloseCtrs() -> u32 {
    let _ = OPEN_REFS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
        Some(n.saturating_sub(1))
    });
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn CollectCtrs(
    value_name: LPCWSTR,
    data: *mut *mut c_void,
    total_bytes: *mut u32,
    num_object_types: *mut u32,
) -> u32 {
    if data.is_null()
        || total_bytes.is_null()
        || num_object_types.is_null()
        || inaccessible(data as usize, size_of::<*mut c_void>(), true).is_some()
        || inaccessible(total_bytes as usize, size_of::<u32>(), true).is_some()
        || inaccessible(num_object_types as usize, size_of::<u32>(), true).is_some()
    {
        return err::ERROR_INVALID_PARAMETER;
    }
    let r_data = (data as usize, size_of::<*mut c_void>());
    let r_bytes = (total_bytes as usize, size_of::<u32>());
    let r_objs = (num_object_types as usize, size_of::<u32>());
    if regions_overlap(r_data, r_bytes)
        || regions_overlap(r_data, r_objs)
        || regions_overlap(r_bytes, r_objs)
    {
        return err::ERROR_INVALID_PARAMETER;
    }

    let query = if value_name.is_null() {
        String::new()
    } else {
        match read_terminated_text(value_name as usize, true, 4096) {
            Ok(s) => s,
            Err(_) => {
                total_bytes.write_unaligned(0);
                num_object_types.write_unaligned(0);
                return err::ERROR_INVALID_PARAMETER;
            }
        }
    };

    if OPEN_REFS.load(Ordering::Acquire) == 0 {
        total_bytes.write_unaligned(0);
        num_object_types.write_unaligned(0);
        return err::ERROR_SUCCESS;
    }

    let first_counter = FIRST_COUNTER.load(Ordering::Acquire);
    let first_help = FIRST_HELP.load(Ordering::Acquire);
    if !query_wants_object(&query, first_counter) {
        total_bytes.write_unaligned(0);
        num_object_types.write_unaligned(0);
        return err::ERROR_SUCCESS;
    }

    let out_ptr = data.read_unaligned();
    let avail = total_bytes.read_unaligned() as usize;
    if avail < TOTAL_BLOCK_LENGTH {
        total_bytes.write_unaligned(0);
        num_object_types.write_unaligned(0);
        return err::ERROR_MORE_DATA;
    }
    if out_ptr.is_null() || inaccessible(out_ptr as usize, TOTAL_BLOCK_LENGTH, true).is_some() {
        total_bytes.write_unaligned(0);
        num_object_types.write_unaligned(0);
        return err::ERROR_INVALID_PARAMETER;
    }

    let mut perf_time = 0i64;
    let mut perf_freq = 0i64;
    QueryPerformanceCounter(&raw mut perf_time);
    QueryPerformanceFrequency(&raw mut perf_freq);

    let (assemblies_loaded, domains_count) = {
        let vm = lock_vm();
        (vm.assemblies.len() as u32, vm.domains_by_id.len() as u32)
    };
    let started = u32::from(super::runtime_started());

    let obj = PerfObjectType {
        total_byte_length: TOTAL_BLOCK_LENGTH as u32,
        definition_length: DEFINITION_LENGTH as u32,
        header_length: size_of::<PerfObjectType>() as u32,
        object_name_title_index: first_counter,
        object_name_title: 0,
        object_help_title_index: first_help,
        object_help_title: 0,
        detail_level: PERF_DETAIL_NOVICE,
        num_counters: NUM_COUNTERS,
        default_counter: 0,
        num_instances: PERF_NO_INSTANCES,
        code_page: 0,
        perf_time,
        perf_freq,
    };

    let make_def = |idx: u32, offset: u32| PerfCounterDefinition {
        byte_length: size_of::<PerfCounterDefinition>() as u32,
        counter_name_title_index: first_counter.wrapping_add(idx * 2),
        counter_name_title: 0,
        counter_help_title_index: first_help.wrapping_add(idx * 2),
        counter_help_title: 0,
        default_scale: 0,
        detail_level: PERF_DETAIL_NOVICE,
        counter_type: PERF_COUNTER_RAWCOUNT,
        counter_size: size_of::<u32>() as u32,
        counter_offset: offset,
    };

    let defs = [
        make_def(1, offset_of!(ClrCounterData, assemblies_loaded) as u32),
        make_def(2, offset_of!(ClrCounterData, domains_count) as u32),
        make_def(3, offset_of!(ClrCounterData, runtime_started) as u32),
    ];

    let counters = ClrCounterData {
        byte_length: size_of::<ClrCounterData>() as u32,
        assemblies_loaded,
        domains_count,
        runtime_started: started,
    };

    let mut wire = [0u8; TOTAL_BLOCK_LENGTH];
    let mut pos = 0usize;
    copy_nonoverlapping(
        (&raw const obj).cast::<u8>(),
        wire.as_mut_ptr().add(pos),
        size_of::<PerfObjectType>(),
    );
    pos += size_of::<PerfObjectType>();
    for def in &defs {
        copy_nonoverlapping(
            (def as *const PerfCounterDefinition).cast::<u8>(),
            wire.as_mut_ptr().add(pos),
            size_of::<PerfCounterDefinition>(),
        );
        pos += size_of::<PerfCounterDefinition>();
    }
    copy_nonoverlapping(
        (&raw const counters).cast::<u8>(),
        wire.as_mut_ptr().add(pos),
        size_of::<ClrCounterData>(),
    );
    debug_assert_eq!(pos + size_of::<ClrCounterData>(), TOTAL_BLOCK_LENGTH);

    copy_nonoverlapping(wire.as_ptr(), out_ptr.cast::<u8>(), TOTAL_BLOCK_LENGTH);
    data.write_unaligned(out_ptr.cast::<u8>().add(TOTAL_BLOCK_LENGTH).cast());
    total_bytes.write_unaligned(TOTAL_BLOCK_LENGTH as u32);
    num_object_types.write_unaligned(1);
    err::ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegSetValueExW};

    #[test]
    fn perf_counters_open_collect_filter_and_close_with_unaligned_outputs() {
        let open_fn: unsafe extern "win64" fn(LPCWSTR) -> u32 = OpenCtrs;
        let collect_fn: unsafe extern "win64" fn(LPCWSTR, *mut *mut c_void, *mut u32, *mut u32) -> u32 =
            CollectCtrs;
        let close_fn: unsafe extern "win64" fn() -> u32 = CloseCtrs;
        assert_eq!(
            crate::lookup("mscoree.dll", "OpenCtrs"),
            Some(open_fn as *const ())
        );
        assert_eq!(
            crate::lookup("mscoree.dll", "CollectCtrs"),
            Some(collect_fn as *const ())
        );
        assert_eq!(
            crate::lookup("mscoree.dll", "CloseCtrs"),
            Some(close_fn as *const ())
        );

        unsafe {
            // Configure custom First Counter / First Help in guest registry.
            let sub = to_wide_z(PERF_SUBKEY);
            let mut hkey: HANDLE = null_mut();
            let rc = RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                sub.as_ptr(),
                0,
                null_mut(),
                0,
                0x20006,
                null_mut(),
                &raw mut hkey,
                null_mut(),
            );
            assert_eq!(rc, err::ERROR_SUCCESS);
            let fc = 4240u32;
            let fh = 4241u32;
            let fc_name = to_wide_z("First Counter");
            let fh_name = to_wide_z("First Help");
            assert_eq!(
                RegSetValueExW(hkey, fc_name.as_ptr(), 0, 4, (&raw const fc).cast(), 4),
                err::ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(hkey, fh_name.as_ptr(), 0, 4, (&raw const fh).cast(), 4),
                err::ERROR_SUCCESS
            );
            RegCloseKey(hkey);

            // Drain any stale open count before testing closed state.
            while OPEN_REFS.load(Ordering::Acquire) > 0 {
                assert_eq!(CloseCtrs(), err::ERROR_SUCCESS);
            }

            let mut buf = [0u8; 256];
            let mut ptr: *mut c_void = buf.as_mut_ptr().cast();
            let mut bytes = 256u32;
            let mut objs = 99u32;
            assert_eq!(
                CollectCtrs(std::ptr::null(), &raw mut ptr, &raw mut bytes, &raw mut objs),
                err::ERROR_SUCCESS
            );
            assert_eq!(bytes, 0);
            assert_eq!(objs, 0);

            assert_eq!(OpenCtrs(std::ptr::null()), err::ERROR_SUCCESS);

            // Negative controls: null pointers, overlapping outputs, too-small buffer.
            assert_eq!(
                CollectCtrs(std::ptr::null(), null_mut(), &raw mut bytes, &raw mut objs),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                CollectCtrs(std::ptr::null(), &raw mut ptr, &raw mut bytes, &raw mut bytes),
                err::ERROR_INVALID_PARAMETER
            );
            let mut small = 64u32;
            let mut small_objs = 5u32;
            assert_eq!(
                CollectCtrs(
                    std::ptr::null(),
                    &raw mut ptr,
                    &raw mut small,
                    &raw mut small_objs
                ),
                err::ERROR_MORE_DATA
            );
            assert_eq!(small, 0);
            assert_eq!(small_objs, 0);

            // Unaligned output pointers + Global query.
            let mut raw_out = [0x5au8; 20];
            let u_ptr = raw_out.as_mut_ptr().add(1).cast::<*mut c_void>();
            let u_bytes = raw_out.as_mut_ptr().add(10).cast::<u32>();
            let u_objs = raw_out.as_mut_ptr().add(15).cast::<u32>();
            let start_ptr: *mut c_void = buf.as_mut_ptr().add(3).cast();
            u_ptr.write_unaligned(start_ptr);
            u_bytes.write_unaligned(250);
            u_objs.write_unaligned(0);

            let global = to_wide_z("Global");
            assert_eq!(
                CollectCtrs(global.as_ptr(), u_ptr, u_bytes, u_objs),
                err::ERROR_SUCCESS
            );
            assert_eq!(u_bytes.read_unaligned() as usize, TOTAL_BLOCK_LENGTH);
            assert_eq!(u_objs.read_unaligned(), 1);
            assert_eq!(
                u_ptr.read_unaligned(),
                start_ptr.cast::<u8>().add(TOTAL_BLOCK_LENGTH).cast()
            );
            assert_eq!((raw_out[0], raw_out[9], raw_out[14], raw_out[19]), (0x5a, 0x5a, 0x5a, 0x5a));

            let obj = start_ptr.cast::<PerfObjectType>().read_unaligned();
            assert_eq!(obj.total_byte_length as usize, TOTAL_BLOCK_LENGTH);
            assert_eq!(obj.object_name_title_index, 4240);
            assert_eq!(obj.object_help_title_index, 4241);
            assert_eq!(obj.num_counters, NUM_COUNTERS);
            assert!(obj.perf_freq > 0);

            // Specific index match and mismatch, plus Foreign query.
            let hit = to_wide_z("100 4240 500");
            ptr = buf.as_mut_ptr().cast();
            bytes = 256;
            objs = 0;
            assert_eq!(
                CollectCtrs(hit.as_ptr(), &raw mut ptr, &raw mut bytes, &raw mut objs),
                err::ERROR_SUCCESS
            );
            assert_eq!(objs, 1);

            let miss = to_wide_z("9999");
            ptr = buf.as_mut_ptr().cast();
            bytes = 256;
            objs = 7;
            assert_eq!(
                CollectCtrs(miss.as_ptr(), &raw mut ptr, &raw mut bytes, &raw mut objs),
                err::ERROR_SUCCESS
            );
            assert_eq!(bytes, 0);
            assert_eq!(objs, 0);

            let foreign = to_wide_z("Foreign \\\\SERVER");
            ptr = buf.as_mut_ptr().cast();
            bytes = 256;
            objs = 7;
            assert_eq!(
                CollectCtrs(foreign.as_ptr(), &raw mut ptr, &raw mut bytes, &raw mut objs),
                err::ERROR_SUCCESS
            );
            assert_eq!(bytes, 0);
            assert_eq!(objs, 0);

            assert_eq!(CloseCtrs(), err::ERROR_SUCCESS);
        }
    }
}
