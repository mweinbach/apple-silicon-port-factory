// Ported from Wine 11.23 dlls/traffic/ and include/traffic.h (LGPL-2.1-or-later)
//! `traffic.dll`: Windows Traffic Control (TC) API.
//!
//! Provides all 21 exports from Wine's `traffic.spec` with client registration,
//! live POSIX `getifaddrs()` interface discovery (`TcEnumerateInterfaces`),
//! interface handles, flow/filter handle management, flow name lookup, and
//! parameter storage.

use crate::com::Guid;
use crate::types::{DWORD, HANDLE, LPVOID, ULONG};
use std::collections::{BTreeSet, HashMap};
use std::ffi::{CStr, c_void};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const NO_ERROR: ULONG = 0;
const ERROR_INVALID_HANDLE: ULONG = 6;
const ERROR_NOT_SUPPORTED: ULONG = 50;
const ERROR_INVALID_PARAMETER: ULONG = 87;
const ERROR_INSUFFICIENT_BUFFER: ULONG = 122;
const ERROR_NOT_FOUND: ULONG = 1168;
const ERROR_INCOMPATIBLE_TCI_VERSION: ULONG = 7501;

const CURRENT_TCI_VERSION: ULONG = 2;
const MAX_STRING_LENGTH: usize = 256;

#[repr(C)]
#[derive(Clone, Copy)]
struct NetworkAddress {
    address_length: u16,
    address_type: u16,
    address: [u8; 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NetworkAddressList {
    address_count: i32,
    address_type: u16,
    address: [NetworkAddress; 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AddressListDescriptor {
    media_type: ULONG,
    address_list: NetworkAddressList,
}
const _: () = assert!(std::mem::size_of::<AddressListDescriptor>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
struct TcIfcDescriptorHeader {
    length: ULONG,
    p_interface_name: *mut u16,
    p_interface_id: *mut u16,
    address_list_desc: AddressListDescriptor,
}
const _: () = assert!(std::mem::size_of::<TcIfcDescriptorHeader>() == 40);

struct TcClient {
    #[allow(dead_code)]
    cl_reg_ctx: usize,
    interfaces: Vec<usize>,
}

struct TcInterface {
    client_id: usize,
    name: String,
    flows: Vec<usize>,
    params: HashMap<Guid, Vec<u8>>,
}

struct TcFlow {
    interface_id: usize,
    name: String,
    #[allow(dead_code)]
    spec_blob: Vec<u8>,
    filters: Vec<usize>,
    params: HashMap<Guid, Vec<u8>>,
}

struct TcFilter {
    flow_id: usize,
    #[allow(dead_code)]
    spec_blob: Vec<u8>,
}

#[derive(Default)]
struct TcState {
    clients: HashMap<usize, TcClient>,
    interfaces: HashMap<usize, TcInterface>,
    flows: HashMap<usize, TcFlow>,
    filters: HashMap<usize, TcFilter>,
}

static NEXT_TC_HANDLE: AtomicUsize = AtomicUsize::new(0x5443_0001);

fn tc_state() -> &'static Mutex<TcState> {
    static STATE: OnceLock<Mutex<TcState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(TcState::default()))
}

fn discover_interface_names() -> Vec<String> {
    let mut names = BTreeSet::new();
    unsafe {
        let mut ifa_head: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifa_head) == 0 && !ifa_head.is_null() {
            let mut cur = ifa_head;
            while !cur.is_null() {
                let name_ptr = (*cur).ifa_name;
                if !name_ptr.is_null() {
                    if let Ok(name) = CStr::from_ptr(name_ptr).to_str() {
                        if !name.is_empty() {
                            names.insert(name.to_string());
                        }
                    }
                }
                cur = (*cur).ifa_next;
            }
            libc::freeifaddrs(ifa_head);
        }
    }
    if names.is_empty() {
        names.insert("en0".to_string());
    }
    names.into_iter().collect()
}

// ---------------------------------------------------------------------------
// Client registration
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn TcRegisterClient(
    tci_version: ULONG,
    cl_reg_ctx: HANDLE,
    client_handler_list: LPVOID,
    p_client_handle: *mut HANDLE,
) -> ULONG {
    if p_client_handle.is_null() || client_handler_list.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if tci_version != CURRENT_TCI_VERSION {
        unsafe { std::ptr::write_unaligned(p_client_handle, std::ptr::null_mut()) };
        return ERROR_INCOMPATIBLE_TCI_VERSION;
    }
    let id = NEXT_TC_HANDLE.fetch_add(1, Ordering::Relaxed);
    tc_state().lock().unwrap().clients.insert(
        id,
        TcClient {
            cl_reg_ctx: cl_reg_ctx as usize,
            interfaces: Vec::new(),
        },
    );
    unsafe { std::ptr::write_unaligned(p_client_handle, id as HANDLE) };
    NO_ERROR
}

pub unsafe extern "win64" fn TcDeregisterClient(client_handle: HANDLE) -> ULONG {
    let cid = client_handle as usize;
    let mut st = tc_state().lock().unwrap();
    let Some(client) = st.clients.remove(&cid) else {
        return ERROR_INVALID_HANDLE;
    };
    for ifc_id in client.interfaces {
        if let Some(ifc) = st.interfaces.remove(&ifc_id) {
            for flow_id in ifc.flows {
                if let Some(flow) = st.flows.remove(&flow_id) {
                    for flt_id in flow.filters {
                        st.filters.remove(&flt_id);
                    }
                }
            }
        }
    }
    NO_ERROR
}

// ---------------------------------------------------------------------------
// Interface enumeration & lifecycle
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn TcEnumerateInterfaces(
    client_handle: HANDLE,
    p_buffer_size: *mut ULONG,
    interface_buffer: *mut u8,
) -> ULONG {
    if p_buffer_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    {
        let st = tc_state().lock().unwrap();
        if !st.clients.contains_key(&(client_handle as usize)) {
            return ERROR_INVALID_HANDLE;
        }
    }
    let names = discover_interface_names();
    let hdr_size = std::mem::size_of::<TcIfcDescriptorHeader>();
    let mut total_bytes: usize = 0;
    let mut records: Vec<(Vec<u16>, Vec<u16>, usize)> = Vec::with_capacity(names.len());
    for name in &names {
        let wide_name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let id_str = format!("\\DEVICE\\TCPIP_{name}");
        let wide_id: Vec<u16> = id_str.encode_utf16().chain(std::iter::once(0)).collect();
        let rec_len = (hdr_size + (wide_name.len() + wide_id.len()) * 2 + 7) & !7;
        total_bytes += rec_len;
        records.push((wide_name, wide_id, rec_len));
    }

    let avail = unsafe { std::ptr::read_unaligned(p_buffer_size) } as usize;
    unsafe { std::ptr::write_unaligned(p_buffer_size, total_bytes as ULONG) };
    if interface_buffer.is_null() || avail < total_bytes {
        return ERROR_INSUFFICIENT_BUFFER;
    }

    let mut offset = 0usize;
    for (wide_name, wide_id, rec_len) in records {
        unsafe {
            let base = interface_buffer.add(offset);
            std::ptr::write_bytes(base, 0, rec_len);
            let name_ptr = base.add(hdr_size) as *mut u16;
            for (i, u) in wide_name.iter().enumerate() {
                std::ptr::write_unaligned(name_ptr.add(i), *u);
            }
            let id_ptr = (base.add(hdr_size + wide_name.len() * 2)) as *mut u16;
            for (i, u) in wide_id.iter().enumerate() {
                std::ptr::write_unaligned(id_ptr.add(i), *u);
            }
            let hdr = TcIfcDescriptorHeader {
                length: rec_len as ULONG,
                p_interface_name: name_ptr,
                p_interface_id: id_ptr,
                address_list_desc: AddressListDescriptor {
                    media_type: 0, // NdisMedium802_3
                    address_list: NetworkAddressList {
                        address_count: 0,
                        address_type: 0,
                        address: [NetworkAddress {
                            address_length: 0,
                            address_type: 0,
                            address: [0],
                        }],
                    },
                },
            };
            std::ptr::write_unaligned(base as *mut TcIfcDescriptorHeader, hdr);
        }
        offset += rec_len;
    }
    NO_ERROR
}

fn open_interface_impl(
    name: String,
    client_handle: HANDLE,
    p_ifc_handle: *mut HANDLE,
) -> ULONG {
    if p_ifc_handle.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cid = client_handle as usize;
    let mut st = tc_state().lock().unwrap();
    if !st.clients.contains_key(&cid) {
        return ERROR_INVALID_HANDLE;
    }
    let ifc_id = NEXT_TC_HANDLE.fetch_add(1, Ordering::Relaxed);
    st.interfaces.insert(
        ifc_id,
        TcInterface {
            client_id: cid,
            name,
            flows: Vec::new(),
            params: HashMap::new(),
        },
    );
    if let Some(c) = st.clients.get_mut(&cid) {
        c.interfaces.push(ifc_id);
    }
    unsafe { std::ptr::write_unaligned(p_ifc_handle, ifc_id as HANDLE) };
    NO_ERROR
}

pub unsafe extern "win64" fn TcOpenInterfaceA(
    p_interface_name: *const u8,
    client_handle: HANDLE,
    _cl_ifc_ctx: HANDLE,
    p_ifc_handle: *mut HANDLE,
) -> ULONG {
    if p_interface_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = unsafe { crate::strings::from_ansi(p_interface_name) };
    open_interface_impl(name, client_handle, p_ifc_handle)
}

pub unsafe extern "win64" fn TcOpenInterfaceW(
    p_interface_name: *const u16,
    client_handle: HANDLE,
    _cl_ifc_ctx: HANDLE,
    p_ifc_handle: *mut HANDLE,
) -> ULONG {
    if p_interface_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = unsafe { crate::strings::from_wide(p_interface_name) };
    open_interface_impl(name, client_handle, p_ifc_handle)
}

pub unsafe extern "win64" fn TcCloseInterface(ifc_handle: HANDLE) -> ULONG {
    let ifc_id = ifc_handle as usize;
    let mut st = tc_state().lock().unwrap();
    let Some(ifc) = st.interfaces.remove(&ifc_id) else {
        return ERROR_INVALID_HANDLE;
    };
    if let Some(c) = st.clients.get_mut(&ifc.client_id) {
        c.interfaces.retain(|&id| id != ifc_id);
    }
    for flow_id in ifc.flows {
        if let Some(flow) = st.flows.remove(&flow_id) {
            for flt_id in flow.filters {
                st.filters.remove(&flt_id);
            }
        }
    }
    NO_ERROR
}

pub unsafe extern "win64" fn TcQueryInterface(
    ifc_handle: HANDLE,
    p_guid_param: *const Guid,
    _notify_change: i32,
    p_buffer_size: *mut ULONG,
    buffer: *mut u8,
) -> ULONG {
    if p_guid_param.is_null() || p_buffer_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let guid = unsafe { std::ptr::read_unaligned(p_guid_param) };
    let st = tc_state().lock().unwrap();
    let Some(ifc) = st.interfaces.get(&(ifc_handle as usize)) else {
        return ERROR_INVALID_HANDLE;
    };
    let Some(data) = ifc.params.get(&guid) else {
        return ERROR_NOT_FOUND;
    };
    let needed = data.len() as ULONG;
    let avail = unsafe { std::ptr::read_unaligned(p_buffer_size) };
    unsafe { std::ptr::write_unaligned(p_buffer_size, needed) };
    if buffer.is_null() || avail < needed {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if !data.is_empty() {
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), buffer, data.len()) };
    }
    NO_ERROR
}

pub unsafe extern "win64" fn TcSetInterface(
    ifc_handle: HANDLE,
    p_guid_param: *const Guid,
    buffer_size: ULONG,
    buffer: *const u8,
) -> ULONG {
    if p_guid_param.is_null() || (buffer.is_null() && buffer_size > 0) {
        return ERROR_INVALID_PARAMETER;
    }
    let guid = unsafe { std::ptr::read_unaligned(p_guid_param) };
    let mut data = vec![0u8; buffer_size as usize];
    if buffer_size > 0 {
        unsafe { std::ptr::copy_nonoverlapping(buffer, data.as_mut_ptr(), data.len()) };
    }
    let mut st = tc_state().lock().unwrap();
    let Some(ifc) = st.interfaces.get_mut(&(ifc_handle as usize)) else {
        return ERROR_INVALID_HANDLE;
    };
    ifc.params.insert(guid, data);
    NO_ERROR
}

// ---------------------------------------------------------------------------
// Flows & filters
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn TcAddFlow(
    ifc_handle: HANDLE,
    _cl_flow_ctx: HANDLE,
    _flags: ULONG,
    p_generic_flow: *const u8,
    p_flow_handle: *mut HANDLE,
) -> ULONG {
    if p_generic_flow.is_null() || p_flow_handle.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let ifc_id = ifc_handle as usize;
    let mut st = tc_state().lock().unwrap();
    let Some(ifc_name) = st.interfaces.get(&ifc_id).map(|i| i.name.clone()) else {
        return ERROR_INVALID_HANDLE;
    };
    let flow_id = NEXT_TC_HANDLE.fetch_add(1, Ordering::Relaxed);
    let flow_name = format!("{ifc_name}_flow_{flow_id:x}");
    st.flows.insert(
        flow_id,
        TcFlow {
            interface_id: ifc_id,
            name: flow_name,
            spec_blob: Vec::new(),
            filters: Vec::new(),
            params: HashMap::new(),
        },
    );
    if let Some(ifc) = st.interfaces.get_mut(&ifc_id) {
        ifc.flows.push(flow_id);
    }
    unsafe { std::ptr::write_unaligned(p_flow_handle, flow_id as HANDLE) };
    NO_ERROR
}

pub unsafe extern "win64" fn TcModifyFlow(
    flow_handle: HANDLE,
    p_generic_flow: *const u8,
) -> ULONG {
    if p_generic_flow.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st = tc_state().lock().unwrap();
    if !st.flows.contains_key(&(flow_handle as usize)) {
        return ERROR_INVALID_HANDLE;
    }
    NO_ERROR
}

pub unsafe extern "win64" fn TcDeleteFlow(flow_handle: HANDLE) -> ULONG {
    let flow_id = flow_handle as usize;
    let mut st = tc_state().lock().unwrap();
    let Some(flow) = st.flows.remove(&flow_id) else {
        return ERROR_INVALID_HANDLE;
    };
    if let Some(ifc) = st.interfaces.get_mut(&flow.interface_id) {
        ifc.flows.retain(|&id| id != flow_id);
    }
    for flt_id in flow.filters {
        st.filters.remove(&flt_id);
    }
    NO_ERROR
}

pub unsafe extern "win64" fn TcGetFlowNameA(
    flow_handle: HANDLE,
    str_size: ULONG,
    p_flow_name: *mut u8,
) -> ULONG {
    if p_flow_name.is_null() || str_size == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let st = tc_state().lock().unwrap();
    let Some(flow) = st.flows.get(&(flow_handle as usize)) else {
        return ERROR_INVALID_HANDLE;
    };
    let bytes = flow.name.as_bytes();
    if (str_size as usize) < bytes.len() + 1 {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p_flow_name, bytes.len());
        std::ptr::write_unaligned(p_flow_name.add(bytes.len()), 0u8);
    }
    NO_ERROR
}

pub unsafe extern "win64" fn TcGetFlowNameW(
    flow_handle: HANDLE,
    str_size: ULONG,
    p_flow_name: *mut u16,
) -> ULONG {
    if p_flow_name.is_null() || str_size == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let st = tc_state().lock().unwrap();
    let Some(flow) = st.flows.get(&(flow_handle as usize)) else {
        return ERROR_INVALID_HANDLE;
    };
    let units: Vec<u16> = flow.name.encode_utf16().chain(std::iter::once(0)).collect();
    if (str_size as usize) < units.len() {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    for (idx, u) in units.iter().enumerate() {
        unsafe { std::ptr::write_unaligned(p_flow_name.add(idx), *u) };
    }
    NO_ERROR
}

pub unsafe extern "win64" fn TcEnumerateFlows(
    ifc_handle: HANDLE,
    p_enum_token: *mut HANDLE,
    p_flow_count: *mut ULONG,
    p_buf_size: *mut ULONG,
    _buffer: *mut c_void,
) -> ULONG {
    if p_enum_token.is_null() || p_flow_count.is_null() || p_buf_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st = tc_state().lock().unwrap();
    if !st.interfaces.contains_key(&(ifc_handle as usize)) {
        return ERROR_INVALID_HANDLE;
    }
    unsafe {
        std::ptr::write_unaligned(p_flow_count, 0);
        std::ptr::write_unaligned(p_buf_size, 0);
        std::ptr::write_unaligned(p_enum_token, std::ptr::null_mut());
    }
    NO_ERROR
}

fn query_flow_by_name(
    flow_name: &str,
    guid: Guid,
    p_buffer_size: *mut ULONG,
    buffer: *mut u8,
) -> ULONG {
    let st = tc_state().lock().unwrap();
    let Some(flow) = st.flows.values().find(|f| f.name == flow_name) else {
        return ERROR_NOT_FOUND;
    };
    let Some(data) = flow.params.get(&guid) else {
        return ERROR_NOT_FOUND;
    };
    let needed = data.len() as ULONG;
    let avail = unsafe { std::ptr::read_unaligned(p_buffer_size) };
    unsafe { std::ptr::write_unaligned(p_buffer_size, needed) };
    if buffer.is_null() || avail < needed {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if !data.is_empty() {
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), buffer, data.len()) };
    }
    NO_ERROR
}

fn set_flow_by_name(flow_name: &str, guid: Guid, data: Vec<u8>) -> ULONG {
    let mut st = tc_state().lock().unwrap();
    let Some(flow) = st.flows.values_mut().find(|f| f.name == flow_name) else {
        return ERROR_NOT_FOUND;
    };
    flow.params.insert(guid, data);
    NO_ERROR
}

pub unsafe extern "win64" fn TcQueryFlowA(
    p_flow_name: *const u8,
    p_guid_param: *const Guid,
    p_buffer_size: *mut ULONG,
    buffer: *mut u8,
) -> ULONG {
    if p_flow_name.is_null() || p_guid_param.is_null() || p_buffer_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = unsafe { crate::strings::from_ansi(p_flow_name) };
    let guid = unsafe { std::ptr::read_unaligned(p_guid_param) };
    query_flow_by_name(&name, guid, p_buffer_size, buffer)
}

pub unsafe extern "win64" fn TcQueryFlowW(
    p_flow_name: *const u16,
    p_guid_param: *const Guid,
    p_buffer_size: *mut ULONG,
    buffer: *mut u8,
) -> ULONG {
    if p_flow_name.is_null() || p_guid_param.is_null() || p_buffer_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = unsafe { crate::strings::from_wide(p_flow_name) };
    let guid = unsafe { std::ptr::read_unaligned(p_guid_param) };
    query_flow_by_name(&name, guid, p_buffer_size, buffer)
}

pub unsafe extern "win64" fn TcSetFlowA(
    p_flow_name: *const u8,
    p_guid_param: *const Guid,
    buffer_size: ULONG,
    buffer: *const u8,
) -> ULONG {
    if p_flow_name.is_null() || p_guid_param.is_null() || (buffer.is_null() && buffer_size > 0) {
        return ERROR_INVALID_PARAMETER;
    }
    let name = unsafe { crate::strings::from_ansi(p_flow_name) };
    let guid = unsafe { std::ptr::read_unaligned(p_guid_param) };
    let mut data = vec![0u8; buffer_size as usize];
    if buffer_size > 0 {
        unsafe { std::ptr::copy_nonoverlapping(buffer, data.as_mut_ptr(), data.len()) };
    }
    set_flow_by_name(&name, guid, data)
}

pub unsafe extern "win64" fn TcSetFlowW(
    p_flow_name: *const u16,
    p_guid_param: *const Guid,
    buffer_size: ULONG,
    buffer: *const u8,
) -> ULONG {
    if p_flow_name.is_null() || p_guid_param.is_null() || (buffer.is_null() && buffer_size > 0) {
        return ERROR_INVALID_PARAMETER;
    }
    let name = unsafe { crate::strings::from_wide(p_flow_name) };
    let guid = unsafe { std::ptr::read_unaligned(p_guid_param) };
    let mut data = vec![0u8; buffer_size as usize];
    if buffer_size > 0 {
        unsafe { std::ptr::copy_nonoverlapping(buffer, data.as_mut_ptr(), data.len()) };
    }
    set_flow_by_name(&name, guid, data)
}

pub unsafe extern "win64" fn TcAddFilter(
    flow_handle: HANDLE,
    p_generic_filter: *const u8,
    p_filter_handle: *mut HANDLE,
) -> ULONG {
    if p_generic_filter.is_null() || p_filter_handle.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let flow_id = flow_handle as usize;
    let mut st = tc_state().lock().unwrap();
    if !st.flows.contains_key(&flow_id) {
        return ERROR_INVALID_HANDLE;
    }
    let flt_id = NEXT_TC_HANDLE.fetch_add(1, Ordering::Relaxed);
    st.filters.insert(
        flt_id,
        TcFilter {
            flow_id,
            spec_blob: Vec::new(),
        },
    );
    if let Some(flow) = st.flows.get_mut(&flow_id) {
        flow.filters.push(flt_id);
    }
    unsafe { std::ptr::write_unaligned(p_filter_handle, flt_id as HANDLE) };
    NO_ERROR
}

pub unsafe extern "win64" fn TcDeleteFilter(filter_handle: HANDLE) -> ULONG {
    let flt_id = filter_handle as usize;
    let mut st = tc_state().lock().unwrap();
    let Some(flt) = st.filters.remove(&flt_id) else {
        return ERROR_INVALID_HANDLE;
    };
    if let Some(flow) = st.flows.get_mut(&flt.flow_id) {
        flow.filters.retain(|&id| id != flt_id);
    }
    NO_ERROR
}

pub unsafe extern "win64" fn TcAddClassMap(
    _flow_handle: HANDLE,
    _p_class_map: LPVOID,
    _p_class_map_handle: *mut HANDLE,
) -> ULONG {
    ERROR_NOT_SUPPORTED
}

#[allow(dead_code)]
fn _keep_tc_consts() -> (usize, DWORD) {
    (MAX_STRING_LENGTH, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tc_register_enumerate_open_flow_filter_lifecycle() {
        let dummy_handlers = [0usize; 4];
        let mut client: HANDLE = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                TcRegisterClient(
                    1,
                    std::ptr::null_mut(),
                    dummy_handlers.as_ptr() as LPVOID,
                    &mut client,
                )
            },
            ERROR_INCOMPATIBLE_TCI_VERSION
        );
        assert_eq!(
            unsafe {
                TcRegisterClient(
                    CURRENT_TCI_VERSION,
                    std::ptr::null_mut(),
                    dummy_handlers.as_ptr() as LPVOID,
                    &mut client,
                )
            },
            NO_ERROR
        );
        assert!(!client.is_null());

        let mut sz: ULONG = 0;
        assert_eq!(
            unsafe { TcEnumerateInterfaces(client, &mut sz, std::ptr::null_mut()) },
            ERROR_INSUFFICIENT_BUFFER
        );
        assert!(sz > 0);

        let mut buf = vec![0u8; sz as usize];
        assert_eq!(
            unsafe { TcEnumerateInterfaces(client, &mut sz, buf.as_mut_ptr()) },
            NO_ERROR
        );
        let first_hdr = unsafe { std::ptr::read_unaligned(buf.as_ptr() as *const TcIfcDescriptorHeader) };
        assert!(!first_hdr.p_interface_name.is_null());

        let mut ifc: HANDLE = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                TcOpenInterfaceW(
                    first_hdr.p_interface_name,
                    client,
                    std::ptr::null_mut(),
                    &mut ifc,
                )
            },
            NO_ERROR
        );
        assert!(!ifc.is_null());

        let dummy_flow_spec = [0u8; 32];
        let mut flow: HANDLE = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                TcAddFlow(
                    ifc,
                    std::ptr::null_mut(),
                    0,
                    dummy_flow_spec.as_ptr(),
                    &mut flow,
                )
            },
            NO_ERROR
        );

        let mut name_buf = [0u16; 128];
        assert_eq!(unsafe { TcGetFlowNameW(flow, 128, name_buf.as_mut_ptr()) }, NO_ERROR);
        let name = unsafe { crate::strings::from_wide(name_buf.as_ptr()) };
        assert!(name.contains("_flow_"));

        let param_guid = Guid::new(0x1122_3344, 0x5566, 0x7788, [1, 2, 3, 4, 5, 6, 7, 8]);
        let val = [0xDEu8, 0xAD, 0xBE, 0xEF];
        assert_eq!(
            unsafe { TcSetFlowW(name_buf.as_ptr(), &param_guid, 4, val.as_ptr()) },
            NO_ERROR
        );
        let mut out_val = [0u8; 4];
        let mut out_sz: ULONG = 4;
        assert_eq!(
            unsafe { TcQueryFlowW(name_buf.as_ptr(), &param_guid, &mut out_sz, out_val.as_mut_ptr()) },
            NO_ERROR
        );
        assert_eq!(out_val, val);

        let dummy_filter = [0u8; 16];
        let mut flt: HANDLE = std::ptr::null_mut();
        assert_eq!(
            unsafe { TcAddFilter(flow, dummy_filter.as_ptr(), &mut flt) },
            NO_ERROR
        );
        assert_eq!(unsafe { TcDeleteFilter(flt) }, NO_ERROR);
        assert_eq!(unsafe { TcDeleteFlow(flow) }, NO_ERROR);
        assert_eq!(unsafe { TcCloseInterface(ifc) }, NO_ERROR);
        assert_eq!(unsafe { TcDeregisterClient(client) }, NO_ERROR);
    }
}
