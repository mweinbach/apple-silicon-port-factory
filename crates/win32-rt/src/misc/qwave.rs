// Ported from Wine 11.23 dlls/qwave/ and include/qos2.h (LGPL-2.1-or-later)
//! `qwave.dll`: Quality Windows Audio/Video Experience (qWave / QoS2) API.
//!
//! Provides all 14 exports from Wine's `qwave.spec` with tracked QoS handles,
//! per-flow socket associations, DSCP / `IP_TOS` socket marking via `ws2_32`,
//! flow enumeration, and `QOSQueryFlow`/`QOSSetFlow` property queries.

use crate::types::{BOOL, DWORD, FALSE, HANDLE, LPVOID, TRUE, ULONG};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const ERROR_INVALID_HANDLE: DWORD = 6;
const ERROR_NOT_SUPPORTED: DWORD = 50;
const ERROR_INVALID_PARAMETER: DWORD = 87;
const ERROR_INSUFFICIENT_BUFFER: DWORD = 122;
const ERROR_NOT_FOUND: DWORD = 1168;

// `qos2.h` enums
const QOS_TRAFFIC_BEST_EFFORT: u32 = 0;
const QOS_TRAFFIC_BACKGROUND: u32 = 1;
const QOS_TRAFFIC_EXCELLENT_EFFORT: u32 = 2;
const QOS_TRAFFIC_AUDIO_VIDEO: u32 = 3;
const QOS_TRAFFIC_VOICE: u32 = 4;
const QOS_TRAFFIC_CONTROL: u32 = 5;

const QOS_QUERY_FLOW_FUNDAMENTALS: u32 = 0;
const QOS_QUERY_PACKET_PRIORITY: u32 = 1;
const QOS_QUERY_OUTGOING_RATE: u32 = 2;

const QOS_SET_TRAFFIC_TYPE: u32 = 0;
const QOS_SET_OUTGOING_RATE: u32 = 1;
const QOS_SET_OUTGOING_DSCP_VALUE: u32 = 2;

const IPPROTO_IP: i32 = 0;
const IP_TOS: i32 = 3;

#[repr(C)]
#[derive(Clone, Copy)]
struct QosVersion {
    major_version: u16,
    minor_version: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct QosFlowFundamentals {
    bottleneck_bandwidth_set: BOOL,
    bottleneck_bandwidth: u64,
    available_bandwidth_set: BOOL,
    available_bandwidth: u64,
    rtt_set: BOOL,
    rtt: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct QosFlowrateOutgoing {
    bandwidth: u64,
    shaping_behavior: u32,
    reason: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct QosPacketPriority {
    conformant_dscp: ULONG,
    non_conformant_dscp: ULONG,
    conformant_l2: ULONG,
    non_conformant_l2: ULONG,
}

#[derive(Clone)]
struct QosFlow {
    traffic_type: u32,
    dscp: u32,
    outgoing_bandwidth: u64,
    shaping_behavior: u32,
    sockets: HashSet<usize>,
}

#[derive(Default)]
struct QosHandleState {
    flows: HashMap<u32, QosFlow>,
    tracked_clients: Vec<Vec<u8>>,
}

static NEXT_QOS_HANDLE: AtomicUsize = AtomicUsize::new(0x5157_0001);
static NEXT_FLOW_ID: AtomicU32 = AtomicU32::new(1);

fn qos_handles() -> &'static Mutex<HashMap<usize, QosHandleState>> {
    static MAP: OnceLock<Mutex<HashMap<usize, QosHandleState>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn default_dscp_for_traffic_type(traffic_type: u32) -> u32 {
    match traffic_type {
        QOS_TRAFFIC_BEST_EFFORT => 0,
        QOS_TRAFFIC_BACKGROUND => 8,       // CS1
        QOS_TRAFFIC_EXCELLENT_EFFORT => 40, // CS5 / AF
        QOS_TRAFFIC_AUDIO_VIDEO => 40,      // CS5
        QOS_TRAFFIC_VOICE => 56,            // CS7 / EF
        QOS_TRAFFIC_CONTROL => 56,          // CS7
        _ => 0,
    }
}

fn apply_socket_dscp(socket: usize, dscp: u32) {
    if socket == 0 || socket == usize::MAX {
        return;
    }
    let tos: i32 = ((dscp & 0x3F) << 2) as i32;
    let _ = unsafe {
        crate::misc::ws2_32::setsockopt(
            socket,
            IPPROTO_IP,
            IP_TOS,
            &tos as *const i32 as *const u8,
            std::mem::size_of::<i32>() as i32,
        )
    };
}

// ---------------------------------------------------------------------------
// Handle & flow lifecycle
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn QOSCreateHandle(
    version: *const c_void,
    qos_handle: *mut HANDLE,
) -> BOOL {
    if version.is_null() || qos_handle.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ver = unsafe { std::ptr::read_unaligned(version as *const QosVersion) };
    if ver.major_version != 1 || ver.minor_version != 0 {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let id = NEXT_QOS_HANDLE.fetch_add(1, Ordering::Relaxed);
    qos_handles()
        .lock()
        .unwrap()
        .insert(id, QosHandleState::default());
    unsafe { std::ptr::write_unaligned(qos_handle, id as HANDLE) };
    TRUE
}

pub unsafe extern "win64" fn QOSCloseHandle(qos_handle: HANDLE) -> BOOL {
    let mut map = qos_handles().lock().unwrap();
    if map.remove(&(qos_handle as usize)).is_some() {
        TRUE
    } else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn QOSAddSocketToFlow(
    qos_handle: HANDLE,
    socket: usize,
    _dest_addr: *const u8,
    traffic_type: u32,
    _flags: DWORD,
    flow_id_ptr: *mut ULONG,
) -> BOOL {
    if flow_id_ptr.is_null() || traffic_type > QOS_TRAFFIC_CONTROL {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let requested_id = unsafe { std::ptr::read_unaligned(flow_id_ptr) };
    let dscp_to_apply: u32;
    let final_flow_id: u32;
    {
        let mut map = qos_handles().lock().unwrap();
        let Some(state) = map.get_mut(&(qos_handle as usize)) else {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        if requested_id == 0 {
            let new_id = NEXT_FLOW_ID.fetch_add(1, Ordering::Relaxed);
            let dscp = default_dscp_for_traffic_type(traffic_type);
            let mut sockets = HashSet::new();
            if socket != 0 && socket != usize::MAX {
                sockets.insert(socket);
            }
            state.flows.insert(
                new_id,
                QosFlow {
                    traffic_type,
                    dscp,
                    outgoing_bandwidth: 100_000_000, // 100 Mbps nominal
                    shaping_behavior: 0,
                    sockets,
                },
            );
            final_flow_id = new_id;
            dscp_to_apply = dscp;
        } else {
            let Some(flow) = state.flows.get_mut(&requested_id) else {
                crate::teb::set_last_error(ERROR_NOT_FOUND);
                return FALSE;
            };
            if socket != 0 && socket != usize::MAX {
                flow.sockets.insert(socket);
            }
            final_flow_id = requested_id;
            dscp_to_apply = flow.dscp;
        }
    }
    apply_socket_dscp(socket, dscp_to_apply);
    unsafe { std::ptr::write_unaligned(flow_id_ptr, final_flow_id) };
    TRUE
}

pub unsafe extern "win64" fn QOSRemoveSocketFromFlow(
    qos_handle: HANDLE,
    socket: usize,
    flow_id: ULONG,
    _flags: DWORD,
) -> BOOL {
    let mut map = qos_handles().lock().unwrap();
    let Some(state) = map.get_mut(&(qos_handle as usize)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if flow_id == 0 {
        for flow in state.flows.values_mut() {
            flow.sockets.remove(&socket);
        }
        state.flows.retain(|_, f| !f.sockets.is_empty());
        return TRUE;
    }
    let Some(flow) = state.flows.get_mut(&flow_id) else {
        crate::teb::set_last_error(ERROR_NOT_FOUND);
        return FALSE;
    };
    flow.sockets.remove(&socket);
    if flow.sockets.is_empty() {
        state.flows.remove(&flow_id);
    }
    TRUE
}

pub unsafe extern "win64" fn QOSEnumerateFlows(
    qos_handle: HANDLE,
    size: *mut ULONG,
    buffer: *mut u8,
) -> BOOL {
    if size.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ids: Vec<ULONG> = {
        let map = qos_handles().lock().unwrap();
        let Some(state) = map.get(&(qos_handle as usize)) else {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        let mut v: Vec<ULONG> = state.flows.keys().copied().collect();
        v.sort_unstable();
        v
    };
    let needed = (ids.len() * std::mem::size_of::<ULONG>()) as ULONG;
    let avail = unsafe { std::ptr::read_unaligned(size) };
    unsafe { std::ptr::write_unaligned(size, needed) };
    if needed == 0 {
        return TRUE;
    }
    if buffer.is_null() || avail < needed {
        crate::teb::set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    for (idx, id) in ids.iter().enumerate() {
        unsafe {
            std::ptr::write_unaligned((buffer as *mut ULONG).add(idx), *id);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn QOSQueryFlow(
    qos_handle: HANDLE,
    flow_id: ULONG,
    operation: u32,
    size: *mut ULONG,
    buffer: *mut u8,
    _flags: DWORD,
    _overlapped: LPVOID,
) -> BOOL {
    if size.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let flow = {
        let map = qos_handles().lock().unwrap();
        let Some(state) = map.get(&(qos_handle as usize)) else {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        match state.flows.get(&flow_id) {
            Some(f) => f.clone(),
            None => {
                crate::teb::set_last_error(ERROR_NOT_FOUND);
                return FALSE;
            }
        }
    };
    let avail = unsafe { std::ptr::read_unaligned(size) };
    match operation {
        QOS_QUERY_FLOW_FUNDAMENTALS => {
            let needed = std::mem::size_of::<QosFlowFundamentals>() as ULONG;
            unsafe { std::ptr::write_unaligned(size, needed) };
            if buffer.is_null() || avail < needed {
                crate::teb::set_last_error(ERROR_INSUFFICIENT_BUFFER);
                return FALSE;
            }
            let out = QosFlowFundamentals {
                bottleneck_bandwidth_set: TRUE,
                bottleneck_bandwidth: 1_000_000_000,
                available_bandwidth_set: TRUE,
                available_bandwidth: flow.outgoing_bandwidth,
                rtt_set: TRUE,
                rtt: 5,
            };
            unsafe { std::ptr::write_unaligned(buffer as *mut QosFlowFundamentals, out) };
            TRUE
        }
        QOS_QUERY_PACKET_PRIORITY => {
            let needed = std::mem::size_of::<QosPacketPriority>() as ULONG;
            unsafe { std::ptr::write_unaligned(size, needed) };
            if buffer.is_null() || avail < needed {
                crate::teb::set_last_error(ERROR_INSUFFICIENT_BUFFER);
                return FALSE;
            }
            let out = QosPacketPriority {
                conformant_dscp: flow.dscp,
                non_conformant_dscp: 0,
                conformant_l2: 0,
                non_conformant_l2: 0,
            };
            unsafe { std::ptr::write_unaligned(buffer as *mut QosPacketPriority, out) };
            TRUE
        }
        QOS_QUERY_OUTGOING_RATE => {
            // Per `qos2.h` / Microsoft Docs, `QOSQueryFlow(QOSQueryOutgoingRate)` outputs a `UINT64` rate in bps.
            let needed = std::mem::size_of::<u64>() as ULONG;
            unsafe { std::ptr::write_unaligned(size, needed) };
            if buffer.is_null() || avail < needed {
                crate::teb::set_last_error(ERROR_INSUFFICIENT_BUFFER);
                return FALSE;
            }
            unsafe { std::ptr::write_unaligned(buffer as *mut u64, flow.outgoing_bandwidth) };
            TRUE
        }
        _ => {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn QOSSetFlow(
    qos_handle: HANDLE,
    flow_id: ULONG,
    operation: u32,
    size: ULONG,
    buffer: *const u8,
    _flags: DWORD,
    _overlapped: LPVOID,
) -> BOOL {
    if buffer.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let sockets_to_remark: Option<(Vec<usize>, u32)> = {
        let mut map = qos_handles().lock().unwrap();
        let Some(state) = map.get_mut(&(qos_handle as usize)) else {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        let Some(flow) = state.flows.get_mut(&flow_id) else {
            crate::teb::set_last_error(ERROR_NOT_FOUND);
            return FALSE;
        };
        match operation {
            QOS_SET_TRAFFIC_TYPE => {
                if size < 4 {
                    crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
                    return FALSE;
                }
                let tt = unsafe { std::ptr::read_unaligned(buffer as *const u32) };
                if tt > QOS_TRAFFIC_CONTROL {
                    crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
                    return FALSE;
                }
                flow.traffic_type = tt;
                flow.dscp = default_dscp_for_traffic_type(tt);
                Some((flow.sockets.iter().copied().collect(), flow.dscp))
            }
            QOS_SET_OUTGOING_RATE => {
                if (size as usize) < std::mem::size_of::<QosFlowrateOutgoing>() {
                    crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
                    return FALSE;
                }
                let rate = unsafe { std::ptr::read_unaligned(buffer as *const QosFlowrateOutgoing) };
                flow.outgoing_bandwidth = rate.bandwidth;
                flow.shaping_behavior = rate.shaping_behavior;
                None
            }
            QOS_SET_OUTGOING_DSCP_VALUE => {
                if size < 4 {
                    crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
                    return FALSE;
                }
                let dscp = unsafe { std::ptr::read_unaligned(buffer as *const u32) };
                if dscp > 63 {
                    crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
                    return FALSE;
                }
                flow.dscp = dscp;
                Some((flow.sockets.iter().copied().collect(), dscp))
            }
            _ => {
                crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
        }
    };
    if let Some((sockets, dscp)) = sockets_to_remark {
        for s in sockets {
            apply_socket_dscp(s, dscp);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn QOSNotifyFlow(
    qos_handle: HANDLE,
    flow_id: ULONG,
    _operation: u32,
    _size: *mut ULONG,
    _buffer: *mut u8,
    _flags: DWORD,
    _overlapped: LPVOID,
) -> BOOL {
    let map = qos_handles().lock().unwrap();
    let Some(state) = map.get(&(qos_handle as usize)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if !state.flows.contains_key(&flow_id) {
        crate::teb::set_last_error(ERROR_NOT_FOUND);
        return FALSE;
    }
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn QOSCancel(qos_handle: HANDLE, _overlapped: LPVOID) -> BOOL {
    let map = qos_handles().lock().unwrap();
    if !map.contains_key(&(qos_handle as usize)) {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    TRUE
}

unsafe fn extract_client_ip_key(dest_addr: *const u8) -> Option<Vec<u8>> {
    if dest_addr.is_null() {
        return None;
    }
    let family = unsafe { std::ptr::read_unaligned(dest_addr as *const u16) };
    match family {
        2 => {
            // AF_INET: 4-byte IPv4 address at offset 4..8 (ignore port & sin_zero padding)
            let mut key = vec![2u8; 5];
            unsafe { std::ptr::copy_nonoverlapping(dest_addr.add(4), key.as_mut_ptr().add(1), 4) };
            Some(key)
        }
        23 => {
            // AF_INET6: 16-byte IPv6 address at offset 8..24 (ignore port, flowinfo, scope_id)
            let mut key = vec![23u8; 17];
            unsafe { std::ptr::copy_nonoverlapping(dest_addr.add(8), key.as_mut_ptr().add(1), 16) };
            Some(key)
        }
        _ => None,
    }
}

pub unsafe extern "win64" fn QOSStartTrackingClient(
    qos_handle: HANDLE,
    dest_addr: *const u8,
    _flags: DWORD,
) -> BOOL {
    let mut map = qos_handles().lock().unwrap();
    let Some(state) = map.get_mut(&(qos_handle as usize)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(addr_key) = (unsafe { extract_client_ip_key(dest_addr) }) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if !state.tracked_clients.contains(&addr_key) {
        state.tracked_clients.push(addr_key);
    }
    TRUE
}

pub unsafe extern "win64" fn QOSStopTrackingClient(
    qos_handle: HANDLE,
    dest_addr: *const u8,
    _flags: DWORD,
) -> BOOL {
    let mut map = qos_handles().lock().unwrap();
    let Some(state) = map.get_mut(&(qos_handle as usize)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(addr_key) = (unsafe { extract_client_ip_key(dest_addr) }) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    state.tracked_clients.retain(|x| x != &addr_key);
    TRUE
}

pub unsafe extern "win64" fn QDLHStartDiagnosingPath(
    _a: LPVOID,
    _b: LPVOID,
    _c: LPVOID,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn QDLHPathDiagnostics(_a: LPVOID, _b: LPVOID, _c: LPVOID) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn ServiceMain(_argc: DWORD, _argv: *mut *mut u16) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qos_handle_flow_dscp_and_enumerate() {
        let bad_ver = QosVersion {
            major_version: 2,
            minor_version: 0,
        };
        let mut h: HANDLE = std::ptr::null_mut();
        assert_eq!(
            unsafe { QOSCreateHandle(&bad_ver as *const _ as *const c_void, &mut h) },
            FALSE
        );
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

        let ver = QosVersion {
            major_version: 1,
            minor_version: 0,
        };
        assert_eq!(
            unsafe { QOSCreateHandle(&ver as *const _ as *const c_void, &mut h) },
            TRUE
        );
        assert!(!h.is_null());

        let mut flow_id: ULONG = 0;
        assert_eq!(
            unsafe {
                QOSAddSocketToFlow(
                    h,
                    0,
                    std::ptr::null(),
                    QOS_TRAFFIC_VOICE,
                    0,
                    &mut flow_id,
                )
            },
            TRUE
        );
        assert_ne!(flow_id, 0);

        let mut prio = QosPacketPriority {
            conformant_dscp: 0,
            non_conformant_dscp: 0,
            conformant_l2: 0,
            non_conformant_l2: 0,
        };
        let mut sz = std::mem::size_of::<QosPacketPriority>() as ULONG;
        assert_eq!(
            unsafe {
                QOSQueryFlow(
                    h,
                    flow_id,
                    QOS_QUERY_PACKET_PRIORITY,
                    &mut sz,
                    &mut prio as *mut _ as *mut u8,
                    0,
                    std::ptr::null_mut(),
                )
            },
            TRUE
        );
        assert_eq!(prio.conformant_dscp, 56);

        let new_dscp: u32 = 46; // EF
        assert_eq!(
            unsafe {
                QOSSetFlow(
                    h,
                    flow_id,
                    QOS_SET_OUTGOING_DSCP_VALUE,
                    4,
                    &new_dscp as *const u32 as *const u8,
                    0,
                    std::ptr::null_mut(),
                )
            },
            TRUE
        );
        assert_eq!(
            unsafe {
                QOSQueryFlow(
                    h,
                    flow_id,
                    QOS_QUERY_PACKET_PRIORITY,
                    &mut sz,
                    &mut prio as *mut _ as *mut u8,
                    0,
                    std::ptr::null_mut(),
                )
            },
            TRUE
        );
        assert_eq!(prio.conformant_dscp, 46);

        let mut enum_buf = [0u32; 4];
        let mut enum_sz: ULONG = 16;
        assert_eq!(
            unsafe { QOSEnumerateFlows(h, &mut enum_sz, enum_buf.as_mut_ptr() as *mut u8) },
            TRUE
        );
        assert_eq!(enum_sz, 4);
        assert_eq!(enum_buf[0], flow_id);

        let mut rate_bps: u64 = 0;
        let mut rate_sz: ULONG = 8;
        assert_eq!(
            unsafe {
                QOSQueryFlow(
                    h,
                    flow_id,
                    QOS_QUERY_OUTGOING_RATE,
                    &mut rate_sz,
                    &mut rate_bps as *mut u64 as *mut u8,
                    0,
                    std::ptr::null_mut(),
                )
            },
            TRUE
        );
        assert_eq!(rate_sz, 8);
        assert_eq!(rate_bps, 100_000_000);

        // IPv6 tracking ignores port/flowinfo and preserves all 16 IPv6 address bytes.
        let mut sa6_a = [0u8; 28];
        sa6_a[0..2].copy_from_slice(&23u16.to_le_bytes());
        sa6_a[2..4].copy_from_slice(&80u16.to_be_bytes());
        sa6_a[8..24].copy_from_slice(&[0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        let mut sa6_b = sa6_a;
        sa6_b[2..4].copy_from_slice(&443u16.to_be_bytes());
        assert_eq!(unsafe { QOSStartTrackingClient(h, sa6_a.as_ptr(), 0) }, TRUE);
        assert_eq!(unsafe { QOSStopTrackingClient(h, sa6_b.as_ptr(), 0) }, TRUE);

        assert_eq!(unsafe { QOSRemoveSocketFromFlow(h, 0, flow_id, 0) }, TRUE);
        assert_eq!(unsafe { QOSCloseHandle(h) }, TRUE);
    }
}
