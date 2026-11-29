// Ported from Wine 11.23 dlls/wsdapi/ (LGPL-2.1-or-later)
//! `wsdapi.dll`: Web Services on Devices (WSDAPI) runtime.
//!
//! Implements:
//! * Hierarchical 16-byte-aligned linked memory (`WSDAllocateLinkedMemory`,
//!   `WSDAttachLinkedMemory`, `WSDDetachLinkedMemory`, `WSDFreeLinkedMemory`).
//! * WSD XML DOM helpers & `IWSDXMLContext` (`WSDXMLCreateContext`, `WSDXMLBuildAnyForSingleElement`,
//!   `WSDXMLAddChild`, `WSDXMLAddSibling`, `WSDXMLCleanupElement`, `WSDXMLGetValueFromAny`,
//!   `WSDXMLCompareNames`, `WSDXMLGetNameFromBuiltinNamespace`).
//! * Transport addressing (`WSDCreateUdpAddress` -> `IWSDUdpAddress`,
//!   `WSDCreateHttpAddress` -> `IWSDHttpAddress`) and message parameters
//!   (`WSDCreateUdpMessageParameters` -> `IWSDUdpMessageParameters`,
//!   `WSDCreateHttpMessageParameters` -> `IWSDHttpMessageParameters`).
//! * WS-Discovery COM objects (`WSDCreateDiscoveryPublisher`/`2`,
//!   `WSDCreateDiscoveryProvider`/`2`), device host/proxy COM objects
//!   (`WSDCreateDeviceHost*`, `WSDCreateDeviceProxy*`), SOAP fault generation
//!   (`WSDGenerateFault`, `WSDGenerateFaultEx`, `WSDProcessFault`), RFC 3986 URI
//!   encoding/decoding (`WSDUriEncode`, `WSDUriDecode`), and configuration options.

use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_add_ref, com_release, guid, qi_helper, register_vtable_once,
    write_null_out, ComObj, ComPtr, Guid,
};
use crate::strings::{from_wide, to_wide_z, wcslen};
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & constants (wsdbase.idl, wsdxml.idl, wsddisco.idl, wsdclient.h, wsdhost.h)
// ---------------------------------------------------------------------------

pub const IID_IWSDAddress: Guid = guid("b9574c6c-12a6-4f74-93a1-3318ff605759");
pub const IID_IWSDTransportAddress: Guid = guid("70d23498-4ee6-4340-a3df-d845d2235467");
pub const IID_IWSDUdpAddress: Guid = guid("74d6124a-a441-4f78-a1eb-97a8d1996893");
pub const IID_IWSDHttpAddress: Guid = guid("d09ac7bd-2a3e-4b85-8605-2737ff3e4ea0");
pub const IID_IWSDMessageParameters: Guid = guid("1fafe8a2-e6fc-4b80-b6cf-b7d45c416d7c");
pub const IID_IWSDUdpMessageParameters: Guid = guid("9934149f-8f0c-447b-aa0b-73124b0ca7f0");
pub const IID_IWSDHttpMessageParameters: Guid = guid("540bd122-5c83-4dec-b396-ea62a2697fdf");
pub const IID_IWSDXMLContext: Guid = guid("75d8f3ee-3e5a-43b4-a15a-bcf6887460c0");
pub const IID_IWSDScopeMatchingRule: Guid = guid("fcafe424-fef5-481a-bd9f-33ce0574256f");
pub const IID_IWSDiscoveryProviderNotify: Guid = guid("73ee3ced-b6e6-4329-a546-3e8ad46563d2");
pub const IID_IWSDiscoveredService: Guid = guid("4bad8a3b-b374-4420-9632-aac945b374aa");
pub const IID_IWSDiscoveryProvider: Guid = guid("8ffc8e55-f0eb-480f-88b7-b435dd281d45");
pub const IID_IWSDiscoveryPublisherNotify: Guid = guid("e67651b0-337a-4b3c-9758-733388568251");
pub const IID_IWSDiscoveryPublisher: Guid = guid("ae01e1a8-3ff9-4148-8116-057cc616fe13");
pub const IID_IWSDDeviceProxy: Guid = guid("eee0c031-c578-4c0e-9a3b-973c35f409db");
pub const IID_IWSDDeviceHost: Guid = guid("917fe891-3d13-4138-9809-934c8abeb12c");

pub const WSDAPI_ADDRESSFAMILY_IPV4: DWORD = 1;
pub const WSDAPI_ADDRESSFAMILY_IPV6: DWORD = 2;

pub const WSD_MAX_TEXT_LENGTH: usize = 8192;

pub const WSDXML_ELEMENT_TYPE: u32 = 0;
pub const WSDXML_TEXT_TYPE: u32 = 1;

pub const WSD_UDP_ONE_WAY: u32 = 0;
pub const WSD_UDP_TWO_WAY: u32 = 1;

pub const WSDAPI_OPTION_MAX_INBOUND_MESSAGE_SIZE: DWORD = 0x0001;
pub const WSDAPI_OPTION_TRACE_XML_TO_DEBUGGER: DWORD = 0x0002;
pub const WSDAPI_OPTION_TRACE_XML_TO_FILE: DWORD = 0x0003;

const E_ABORT: HRESULT = 0x8000_4004u32 as HRESULT;
const STG_E_INVALIDFUNCTION: HRESULT = 0x8003_0001u32 as HRESULT;
const HRESULT_WSAHOST_NOT_FOUND: HRESULT = 0x8007_2AF9u32 as HRESULT;

const WIN_AF_INET: u16 = 2;
const WIN_AF_INET6: u16 = 23;
const SOCKADDR_STORAGE_SIZE: usize = 128;

const SOAP_ENVELOPE_NS: &str = "http://www.w3.org/2003/05/soap-envelope";
const WS_ADDRESSING_NS: &str = "http://schemas.xmlsoap.org/ws/2004/08/addressing";
const WS_DISCOVERY_NS: &str = "http://schemas.xmlsoap.org/ws/2005/04/discovery";
const XML_SCHEMA_NS: &str = "http://www.w3.org/2001/XMLSchema";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

// ---------------------------------------------------------------------------
// ABI structures (wsdxmldom.h, wsdtypes.h, wsdbase.idl — Win64)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSDXML_TYPE {
    pub Uri: LPCWSTR,
    pub Table: *const u8,
}
const _: () = assert!(std::mem::size_of::<WSDXML_TYPE>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSDXML_NAMESPACE {
    pub Uri: LPCWSTR,
    pub PreferredPrefix: LPCWSTR,
    pub Names: *mut WSDXML_NAME,
    pub NamesCount: WORD,
    pub Encoding: WORD,
}
const _: () = assert!(std::mem::size_of::<WSDXML_NAMESPACE>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSDXML_NAME {
    pub Space: *mut WSDXML_NAMESPACE,
    pub LocalName: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<WSDXML_NAME>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSDXML_PREFIX_MAPPING {
    pub Refs: DWORD,
    pub Next: *mut WSDXML_PREFIX_MAPPING,
    pub Space: *mut WSDXML_NAMESPACE,
    pub Prefix: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<WSDXML_PREFIX_MAPPING>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSDXML_ATTRIBUTE {
    pub Element: *mut WSDXML_ELEMENT,
    pub Next: *mut WSDXML_ATTRIBUTE,
    pub Name: *mut WSDXML_NAME,
    pub Value: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<WSDXML_ATTRIBUTE>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSDXML_NODE {
    pub Type: u32,
    pub Parent: *mut WSDXML_ELEMENT,
    pub Next: *mut WSDXML_NODE,
}
const _: () = assert!(std::mem::size_of::<WSDXML_NODE>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSDXML_ELEMENT {
    pub Node: WSDXML_NODE,
    pub Name: *mut WSDXML_NAME,
    pub FirstAttribute: *mut WSDXML_ATTRIBUTE,
    pub FirstChild: *mut WSDXML_NODE,
    pub PrefixMappings: *mut WSDXML_PREFIX_MAPPING,
}
const _: () = assert!(std::mem::size_of::<WSDXML_ELEMENT>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSDXML_TEXT {
    pub Node: WSDXML_NODE,
    pub Text: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<WSDXML_TEXT>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSDUdpRetransmitParams {
    pub ulSendDelay: ULONG,
    pub ulRepeat: ULONG,
    pub ulRepeatMinDelay: ULONG,
    pub ulRepeatMaxDelay: ULONG,
    pub ulRepeatUpperDelay: ULONG,
}
const _: () = assert!(std::mem::size_of::<WSDUdpRetransmitParams>() == 20);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_NAME_LIST {
    pub Next: *mut WSD_NAME_LIST,
    pub Element: *mut WSDXML_NAME,
}
const _: () = assert!(std::mem::size_of::<WSD_NAME_LIST>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_URI_LIST {
    pub Next: *mut WSD_URI_LIST,
    pub Element: LPCWSTR,
}
const _: () = assert!(std::mem::size_of::<WSD_URI_LIST>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_REFERENCE_PARAMETERS {
    pub Any: *mut WSDXML_ELEMENT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_REFERENCE_PROPERTIES {
    pub Any: *mut WSDXML_ELEMENT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_ENDPOINT_REFERENCE {
    pub Address: LPCWSTR,
    pub ReferenceProperties: WSD_REFERENCE_PROPERTIES,
    pub ReferenceParameters: WSD_REFERENCE_PARAMETERS,
    pub PortType: *mut WSDXML_NAME,
    pub ServiceName: *mut WSDXML_NAME,
    pub Any: *mut WSDXML_ELEMENT,
}
const _: () = assert!(std::mem::size_of::<WSD_ENDPOINT_REFERENCE>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_APP_SEQUENCE {
    pub InstanceId: ULONGLONG,
    pub SequenceId: LPCWSTR,
    pub MessageNumber: ULONGLONG,
}
const _: () = assert!(std::mem::size_of::<WSD_APP_SEQUENCE>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_HEADER_RELATESTO {
    pub RelationshipType: *mut WSDXML_NAME,
    pub MessageID: LPCWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_SOAP_HEADER {
    pub To: LPCWSTR,
    pub Action: LPCWSTR,
    pub MessageID: LPCWSTR,
    pub RelatesTo: WSD_HEADER_RELATESTO,
    pub ReplyTo: *mut WSD_ENDPOINT_REFERENCE,
    pub From: *mut WSD_ENDPOINT_REFERENCE,
    pub FaultTo: *mut WSD_ENDPOINT_REFERENCE,
    pub AppSequence: *mut WSD_APP_SEQUENCE,
    pub AnyHeaders: *mut WSDXML_ELEMENT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_SOAP_MESSAGE {
    pub Header: WSD_SOAP_HEADER,
    pub Body: *mut c_void,
    pub BodyType: *mut WSDXML_TYPE,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_SCOPES {
    pub MatchBy: LPCWSTR,
    pub Scopes: *mut WSD_URI_LIST,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_PROBE {
    pub Types: *mut WSD_NAME_LIST,
    pub Scopes: *mut WSD_SCOPES,
    pub Any: *mut WSDXML_ELEMENT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_LOCALIZED_STRING {
    pub lang: LPCWSTR,
    pub String: LPCWSTR,
}
const _: () = assert!(std::mem::size_of::<WSD_LOCALIZED_STRING>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_LOCALIZED_STRING_LIST {
    pub Next: *mut WSD_LOCALIZED_STRING_LIST,
    pub Element: *mut WSD_LOCALIZED_STRING,
}
const _: () = assert!(std::mem::size_of::<WSD_LOCALIZED_STRING_LIST>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_SOAP_FAULT_SUBCODE {
    pub Value: *mut WSDXML_NAME,
    pub Subcode: *mut WSD_SOAP_FAULT_SUBCODE,
}
const _: () = assert!(std::mem::size_of::<WSD_SOAP_FAULT_SUBCODE>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_SOAP_FAULT_CODE {
    pub Value: *mut WSDXML_NAME,
    pub Subcode: *mut WSD_SOAP_FAULT_SUBCODE,
}
const _: () = assert!(std::mem::size_of::<WSD_SOAP_FAULT_CODE>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_SOAP_FAULT_REASON {
    pub Text: *mut WSD_LOCALIZED_STRING_LIST,
}
const _: () = assert!(std::mem::size_of::<WSD_SOAP_FAULT_REASON>() == 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_SOAP_FAULT {
    pub Code: *mut WSD_SOAP_FAULT_CODE,
    pub Reason: *mut WSD_SOAP_FAULT_REASON,
    pub Node: LPCWSTR,
    pub Role: LPCWSTR,
    pub Detail: *mut WSDXML_ELEMENT,
}
const _: () = assert!(std::mem::size_of::<WSD_SOAP_FAULT>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WSD_CONFIG_PARAM {
    pub configParamType: u32,
    pub pConfigData: *mut c_void,
    pub dwConfigDataSize: DWORD,
}

// ---------------------------------------------------------------------------
// 1. Hierarchical Linked Memory Allocator (16-byte aligned, UAF-safe)
// ---------------------------------------------------------------------------

const LINKED_ALIGN: usize = 2 * std::mem::size_of::<*const c_void>();

struct LinkedNode {
    layout: Layout,
    parent: Option<usize>,
    children: Vec<usize>,
}

fn linked_mem() -> &'static Mutex<HashMap<usize, LinkedNode>> {
    static MAP: OnceLock<Mutex<HashMap<usize, LinkedNode>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn is_descendant(map: &HashMap<usize, LinkedNode>, root: usize, needle: usize) -> bool {
    let mut stack = vec![root];
    let mut seen = HashSet::new();
    while let Some(cur) = stack.pop() {
        if cur == needle {
            return true;
        }
        if !seen.insert(cur) {
            continue;
        }
        if let Some(node) = map.get(&cur) {
            stack.extend_from_slice(&node.children);
        }
    }
    false
}

pub unsafe extern "win64" fn WSDAllocateLinkedMemory(
    p_parent: *mut c_void,
    cb_size: SIZE_T,
) -> *mut c_void {
    let alloc_size = cb_size.max(1);
    let Ok(layout) = Layout::from_size_align(alloc_size, LINKED_ALIGN) else {
        return std::ptr::null_mut();
    };
    let ptr = alloc_zeroed(layout);
    if ptr.is_null() {
        return std::ptr::null_mut();
    }
    let key = ptr as usize;
    let parent_key = p_parent as usize;

    let mut map = linked_mem().lock().unwrap_or_else(|e| e.into_inner());
    let attached_parent = if parent_key != 0 {
        if let Some(parent_node) = map.get_mut(&parent_key) {
            parent_node.children.push(key);
            Some(parent_key)
        } else {
            None
        }
    } else {
        None
    };

    map.insert(
        key,
        LinkedNode {
            layout,
            parent: attached_parent,
            children: Vec::new(),
        },
    );
    ptr as *mut c_void
}

pub unsafe extern "win64" fn WSDAttachLinkedMemory(p_parent: *mut c_void, p_child: *mut c_void) {
    let parent_key = p_parent as usize;
    let child_key = p_child as usize;
    if parent_key == 0 || child_key == 0 || parent_key == child_key {
        return;
    }
    let mut map = linked_mem().lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&parent_key) || !map.contains_key(&child_key) {
        return;
    }
    if is_descendant(&map, child_key, parent_key) {
        return;
    }
    if let Some(old_parent) = map.get(&child_key).and_then(|n| n.parent) {
        if let Some(op) = map.get_mut(&old_parent) {
            op.children.retain(|&c| c != child_key);
        }
    }
    if let Some(ch) = map.get_mut(&child_key) {
        ch.parent = Some(parent_key);
    }
    if let Some(pa) = map.get_mut(&parent_key) {
        if !pa.children.contains(&child_key) {
            pa.children.push(child_key);
        }
    }
}

pub unsafe extern "win64" fn WSDDetachLinkedMemory(p_void: *mut c_void) {
    let key = p_void as usize;
    if key == 0 {
        return;
    }
    let mut map = linked_mem().lock().unwrap_or_else(|e| e.into_inner());
    let old_parent = map.get_mut(&key).and_then(|n| n.parent.take());
    if let Some(pk) = old_parent {
        if let Some(p) = map.get_mut(&pk) {
            p.children.retain(|&c| c != key);
        }
    }
}

pub unsafe extern "win64" fn WSDFreeLinkedMemory(p_void: *mut c_void) {
    let root_key = p_void as usize;
    if root_key == 0 {
        return;
    }
    let to_free: Vec<(usize, Layout)> = {
        let mut map = linked_mem().lock().unwrap_or_else(|e| e.into_inner());
        let Some(root_node) = map.remove(&root_key) else {
            return;
        };
        if let Some(pk) = root_node.parent {
            if let Some(p) = map.get_mut(&pk) {
                p.children.retain(|&c| c != root_key);
            }
        }
        let mut free_list = vec![(root_key, root_node.layout)];
        let mut stack = root_node.children;
        while let Some(child_key) = stack.pop() {
            if let Some(child_node) = map.remove(&child_key) {
                free_list.push((child_key, child_node.layout));
                stack.extend(child_node.children);
            }
        }
        free_list
    };
    for (addr, layout) in to_free {
        dealloc(addr as *mut u8, layout);
    }
}

// Linked memory duplication helpers

unsafe fn dup_wide_linked(parent: *mut c_void, s: &str) -> LPWSTR {
    let w = to_wide_z(s);
    let byte_len = w.len() * 2;
    let p = WSDAllocateLinkedMemory(parent, byte_len) as LPWSTR;
    if !p.is_null() {
        std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, p as *mut u8, byte_len);
    }
    p
}

unsafe fn dup_wide_ptr_linked(parent: *mut c_void, src: LPCWSTR) -> LPWSTR {
    if src.is_null() {
        return std::ptr::null_mut();
    }
    dup_wide_linked(parent, &from_wide(src))
}

unsafe fn dup_namespace_linked(
    parent: *mut c_void,
    uri: &str,
    prefix: &str,
    encoding: WORD,
) -> *mut WSDXML_NAMESPACE {
    let ns = WSDAllocateLinkedMemory(parent, std::mem::size_of::<WSDXML_NAMESPACE>())
        as *mut WSDXML_NAMESPACE;
    if ns.is_null() {
        return std::ptr::null_mut();
    }
    let uri_p = dup_wide_linked(ns as *mut c_void, uri);
    let pfx_p = dup_wide_linked(ns as *mut c_void, prefix);
    if uri_p.is_null() || pfx_p.is_null() {
        WSDFreeLinkedMemory(ns as *mut c_void);
        return std::ptr::null_mut();
    }
    std::ptr::write_unaligned(
        ns,
        WSDXML_NAMESPACE {
            Uri: uri_p,
            PreferredPrefix: pfx_p,
            Names: std::ptr::null_mut(),
            NamesCount: 0,
            Encoding: encoding,
        },
    );
    ns
}

unsafe fn dup_name_raw_linked(
    parent: *mut c_void,
    src: *const WSDXML_NAME,
) -> *mut WSDXML_NAME {
    if src.is_null() {
        return std::ptr::null_mut();
    }
    let name_val = std::ptr::read_unaligned(src);
    let dst = WSDAllocateLinkedMemory(parent, std::mem::size_of::<WSDXML_NAME>()) as *mut WSDXML_NAME;
    if dst.is_null() {
        return std::ptr::null_mut();
    }
    let space_dup = if !name_val.Space.is_null() {
        let sp = std::ptr::read_unaligned(name_val.Space);
        let uri = if sp.Uri.is_null() { String::new() } else { from_wide(sp.Uri) };
        let pfx = if sp.PreferredPrefix.is_null() {
            String::new()
        } else {
            from_wide(sp.PreferredPrefix)
        };
        dup_namespace_linked(dst as *mut c_void, &uri, &pfx, sp.Encoding)
    } else {
        std::ptr::null_mut()
    };
    let local_dup = if !name_val.LocalName.is_null() {
        dup_wide_ptr_linked(dst as *mut c_void, name_val.LocalName)
    } else {
        WSDFreeLinkedMemory(dst as *mut c_void);
        return std::ptr::null_mut();
    };
    if local_dup.is_null() {
        WSDFreeLinkedMemory(dst as *mut c_void);
        return std::ptr::null_mut();
    }
    std::ptr::write_unaligned(
        dst,
        WSDXML_NAME {
            Space: space_dup,
            LocalName: local_dup,
        },
    );
    dst
}

// ---------------------------------------------------------------------------
// 2. WSD XML DOM helpers & IWSDXMLContext
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WSDXMLAddChild(
    p_parent: *mut WSDXML_ELEMENT,
    p_child: *mut WSDXML_ELEMENT,
) -> HRESULT {
    if p_parent.is_null() || p_child.is_null() {
        return E_INVALIDARG;
    }
    let child_node_ptr = p_child as *mut WSDXML_NODE;
    let mut child_node = std::ptr::read_unaligned(child_node_ptr);
    if !child_node.Parent.is_null() {
        return E_INVALIDARG;
    }
    let mut parent = std::ptr::read_unaligned(p_parent);
    if parent.FirstChild.is_null() {
        parent.FirstChild = child_node_ptr;
        std::ptr::write_unaligned(p_parent, parent);
    } else {
        let hr = WSDXMLAddSibling(parent.FirstChild as *mut WSDXML_ELEMENT, p_child);
        if hr < 0 {
            return hr;
        }
        child_node = std::ptr::read_unaligned(child_node_ptr);
    }
    child_node.Parent = p_parent;
    std::ptr::write_unaligned(child_node_ptr, child_node);
    WSDAttachLinkedMemory(p_parent as *mut c_void, p_child as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn WSDXMLAddSibling(
    p_first: *mut WSDXML_ELEMENT,
    p_second: *mut WSDXML_ELEMENT,
) -> HRESULT {
    if p_first.is_null() || p_second.is_null() {
        return E_INVALIDARG;
    }
    // Operate strictly on the 24-byte `WSDXML_NODE` prefix because `p_first` (or `p_second`)
    // may be a 32-byte `WSDXML_TEXT` node rather than a 56-byte `WSDXML_ELEMENT`.
    let first_node_ptr = p_first as *mut WSDXML_NODE;
    let second_node_ptr = p_second as *mut WSDXML_NODE;
    let mut first_node = std::ptr::read_unaligned(first_node_ptr);
    let shared_parent = first_node.Parent;
    if first_node.Next.is_null() {
        first_node.Next = second_node_ptr;
        std::ptr::write_unaligned(first_node_ptr, first_node);
    } else {
        let mut cur_ptr = first_node.Next;
        loop {
            let mut cur = std::ptr::read_unaligned(cur_ptr);
            if cur.Next.is_null() {
                cur.Next = second_node_ptr;
                std::ptr::write_unaligned(cur_ptr, cur);
                break;
            }
            cur_ptr = cur.Next;
        }
    }
    let mut second_node = std::ptr::read_unaligned(second_node_ptr);
    second_node.Parent = shared_parent;
    std::ptr::write_unaligned(second_node_ptr, second_node);
    WSDAttachLinkedMemory(shared_parent as *mut c_void, p_second as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn WSDXMLBuildAnyForSingleElement(
    p_element_name: *mut WSDXML_NAME,
    psz_text: LPCWSTR,
    pp_any: *mut *mut WSDXML_ELEMENT,
) -> HRESULT {
    if p_element_name.is_null()
        || (!psz_text.is_null() && wcslen(psz_text) > WSD_MAX_TEXT_LENGTH)
    {
        return E_INVALIDARG;
    }
    if pp_any.is_null() {
        return E_POINTER;
    }
    let elem = WSDAllocateLinkedMemory(std::ptr::null_mut(), std::mem::size_of::<WSDXML_ELEMENT>())
        as *mut WSDXML_ELEMENT;
    if elem.is_null() {
        return E_OUTOFMEMORY;
    }
    let dup_name = dup_name_raw_linked(elem as *mut c_void, p_element_name);
    if dup_name.is_null() {
        WSDFreeLinkedMemory(elem as *mut c_void);
        return E_OUTOFMEMORY;
    }
    let mut first_child: *mut WSDXML_NODE = std::ptr::null_mut();
    if !psz_text.is_null() {
        let child = WSDAllocateLinkedMemory(elem as *mut c_void, std::mem::size_of::<WSDXML_TEXT>())
            as *mut WSDXML_TEXT;
        if child.is_null() {
            WSDFreeLinkedMemory(elem as *mut c_void);
            return E_OUTOFMEMORY;
        }
        let text_dup = dup_wide_ptr_linked(child as *mut c_void, psz_text);
        if text_dup.is_null() {
            WSDFreeLinkedMemory(elem as *mut c_void);
            return E_OUTOFMEMORY;
        }
        std::ptr::write_unaligned(
            child,
            WSDXML_TEXT {
                Node: WSDXML_NODE {
                    Type: WSDXML_TEXT_TYPE,
                    Parent: elem,
                    Next: std::ptr::null_mut(),
                },
                Text: text_dup,
            },
        );
        first_child = child as *mut WSDXML_NODE;
    }

    std::ptr::write_unaligned(
        elem,
        WSDXML_ELEMENT {
            Node: WSDXML_NODE {
                Type: WSDXML_ELEMENT_TYPE,
                Parent: std::ptr::null_mut(),
                Next: std::ptr::null_mut(),
            },
            Name: dup_name,
            FirstAttribute: std::ptr::null_mut(),
            FirstChild: first_child,
            PrefixMappings: std::ptr::null_mut(),
        },
    );
    std::ptr::write_unaligned(pp_any, elem);
    S_OK
}

pub unsafe extern "win64" fn WSDXMLCleanupElement(p_any: *mut WSDXML_ELEMENT) -> HRESULT {
    if p_any.is_null() {
        return E_INVALIDARG;
    }
    WSDFreeLinkedMemory(p_any as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn WSDXMLGetValueFromAny(
    psz_namespace: LPCWSTR,
    psz_name: LPCWSTR,
    p_any: *mut WSDXML_ELEMENT,
    ppsz_value: *mut LPCWSTR,
) -> HRESULT {
    if p_any.is_null() {
        return E_INVALIDARG;
    }
    if ppsz_value.is_null() {
        return E_POINTER;
    }
    if psz_namespace.is_null()
        || psz_name.is_null()
        || wcslen(psz_namespace) > WSD_MAX_TEXT_LENGTH
        || wcslen(psz_name) > WSD_MAX_TEXT_LENGTH
    {
        return E_INVALIDARG;
    }

    let target_ns = from_wide(psz_namespace);
    let target_name = from_wide(psz_name);
    let mut cur_ptr = p_any as *mut WSDXML_NODE;

    while !cur_ptr.is_null() {
        let node = std::ptr::read_unaligned(cur_ptr);
        if node.Type == WSDXML_ELEMENT_TYPE {
            let elem = std::ptr::read_unaligned(cur_ptr as *const WSDXML_ELEMENT);
            if !elem.Name.is_null() {
                let name_rec = std::ptr::read_unaligned(elem.Name);
                let local_ok = !name_rec.LocalName.is_null()
                    && from_wide(name_rec.LocalName) == target_name;
                let ns_ok = !name_rec.Space.is_null() && {
                    let sp = std::ptr::read_unaligned(name_rec.Space);
                    !sp.Uri.is_null() && from_wide(sp.Uri) == target_ns
                };
                if local_ok && ns_ok {
                    if elem.FirstChild.is_null() {
                        return E_FAIL;
                    }
                    let fc = std::ptr::read_unaligned(elem.FirstChild);
                    if fc.Type != WSDXML_TEXT_TYPE {
                        return E_FAIL;
                    }
                    let txt = std::ptr::read_unaligned(elem.FirstChild as *const WSDXML_TEXT);
                    std::ptr::write_unaligned(ppsz_value, txt.Text as LPCWSTR);
                    return S_OK;
                }
            }
        }
        cur_ptr = node.Next;
    }
    E_FAIL
}

pub unsafe extern "win64" fn WSDXMLCompareNames(
    p_name1: *const WSDXML_NAME,
    p_name2: *const WSDXML_NAME,
) -> BOOL {
    if p_name1.is_null() || p_name2.is_null() {
        return FALSE;
    }
    let n1 = std::ptr::read_unaligned(p_name1);
    let n2 = std::ptr::read_unaligned(p_name2);
    if n1.LocalName.is_null() || n2.LocalName.is_null() || n1.Space.is_null() || n2.Space.is_null() {
        return FALSE;
    }
    let s1 = std::ptr::read_unaligned(n1.Space);
    let s2 = std::ptr::read_unaligned(n2.Space);
    if s1.Uri.is_null() || s2.Uri.is_null() {
        return FALSE;
    }
    if from_wide(n1.LocalName) == from_wide(n2.LocalName) && from_wide(s1.Uri) == from_wide(s2.Uri) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn WSDXMLGetNameFromBuiltinNamespace(
    psz_namespace: LPCWSTR,
    psz_name: LPCWSTR,
    pp_name: *mut *mut WSDXML_NAME,
) -> HRESULT {
    if pp_name.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_name);
    if psz_namespace.is_null() || psz_name.is_null() {
        return E_INVALIDARG;
    }
    let ns_uri = from_wide(psz_namespace);
    let local = from_wide(psz_name);
    let prefix = match ns_uri.as_str() {
        SOAP_ENVELOPE_NS => "soap",
        WS_ADDRESSING_NS => "wsa",
        WS_DISCOVERY_NS => "wsd",
        XML_SCHEMA_NS => "xsd",
        XML_NS => "xml",
        _ => return E_INVALIDARG,
    };
    let name_ptr = WSDAllocateLinkedMemory(std::ptr::null_mut(), std::mem::size_of::<WSDXML_NAME>())
        as *mut WSDXML_NAME;
    if name_ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    let sp = dup_namespace_linked(name_ptr as *mut c_void, &ns_uri, prefix, 0);
    let loc = dup_wide_linked(name_ptr as *mut c_void, &local);
    if sp.is_null() || loc.is_null() {
        WSDFreeLinkedMemory(name_ptr as *mut c_void);
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(
        name_ptr,
        WSDXML_NAME {
            Space: sp,
            LocalName: loc,
        },
    );
    std::ptr::write_unaligned(pp_name, name_ptr);
    S_OK
}

// --- IWSDXMLContext COM object ---

#[derive(Clone)]
struct XmlNsEntry {
    uri: String,
    preferred_prefix: String,
    encoding: WORD,
    names: Vec<String>,
}

struct XmlContextState {
    namespaces: Vec<XmlNsEntry>,
    next_unknown_prefix: u32,
}

impl XmlContextState {
    fn is_prefix_unique(&self, prefix: &str) -> bool {
        !self.namespaces.iter().any(|n| n.preferred_prefix == prefix)
    }

    fn generate_prefix(&mut self) -> Option<String> {
        while self.next_unknown_prefix < 1000 {
            let candidate = format!("un{}", self.next_unknown_prefix);
            self.next_unknown_prefix += 1;
            if self.is_prefix_unique(&candidate) {
                return Some(candidate);
            }
        }
        None
    }

    fn add_namespace(&mut self, uri: &str, suggested: &str) -> Result<XmlNsEntry, HRESULT> {
        if let Some(pos) = self.namespaces.iter().position(|n| n.uri == uri) {
            if self.namespaces[pos].preferred_prefix != suggested {
                let new_pfx = if self.is_prefix_unique(suggested) {
                    suggested.to_string()
                } else {
                    self.generate_prefix().ok_or(E_FAIL)?
                };
                self.namespaces[pos].preferred_prefix = new_pfx;
            }
            return Ok(self.namespaces[pos].clone());
        }
        let prefix = if self.is_prefix_unique(suggested) {
            suggested.to_string()
        } else {
            self.generate_prefix().ok_or(E_FAIL)?
        };
        let entry = XmlNsEntry {
            uri: uri.to_string(),
            preferred_prefix: prefix,
            encoding: 0,
            names: Vec::new(),
        };
        self.namespaces.push(entry.clone());
        Ok(entry)
    }

    fn add_name_to_namespace(&mut self, uri: &str, name: &str) -> Result<XmlNsEntry, HRESULT> {
        let pos = if let Some(idx) = self.namespaces.iter().position(|n| n.uri == uri) {
            idx
        } else {
            let prefix = self.generate_prefix().ok_or(E_FAIL)?;
            self.namespaces.push(XmlNsEntry {
                uri: uri.to_string(),
                preferred_prefix: prefix,
                encoding: 0,
                names: Vec::new(),
            });
            self.namespaces.len() - 1
        };
        if !self.namespaces[pos].names.iter().any(|n| n == name) {
            self.namespaces[pos].names.push(name.to_string());
        }
        Ok(self.namespaces[pos].clone())
    }
}

struct XmlContextInner {
    state: Mutex<XmlContextState>,
}

unsafe extern "win64" fn xml_ctx_qi(
    this: *mut ComObj<XmlContextInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWSDXMLContext])
}

unsafe extern "win64" fn xml_ctx_add_namespace(
    this: *mut ComObj<XmlContextInner>,
    psz_uri: LPCWSTR,
    psz_suggested_prefix: LPCWSTR,
    pp_namespace: *mut *mut WSDXML_NAMESPACE,
) -> HRESULT {
    if this.is_null()
        || psz_uri.is_null()
        || psz_suggested_prefix.is_null()
        || wcslen(psz_uri) > WSD_MAX_TEXT_LENGTH
        || wcslen(psz_suggested_prefix) > WSD_MAX_TEXT_LENGTH
    {
        return E_INVALIDARG;
    }
    let uri = from_wide(psz_uri);
    let suggested = from_wide(psz_suggested_prefix);
    let entry = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        match st.add_namespace(&uri, &suggested) {
            Ok(e) => e,
            Err(hr) => return hr,
        }
    };
    if !pp_namespace.is_null() {
        let ns = dup_namespace_linked(
            std::ptr::null_mut(),
            &entry.uri,
            &entry.preferred_prefix,
            entry.encoding,
        );
        if ns.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::write_unaligned(pp_namespace, ns);
    }
    S_OK
}

unsafe extern "win64" fn xml_ctx_add_name_to_namespace(
    this: *mut ComObj<XmlContextInner>,
    psz_uri: LPCWSTR,
    psz_name: LPCWSTR,
    pp_name: *mut *mut WSDXML_NAME,
) -> HRESULT {
    if this.is_null()
        || psz_uri.is_null()
        || psz_name.is_null()
        || wcslen(psz_uri) > WSD_MAX_TEXT_LENGTH
        || wcslen(psz_name) > WSD_MAX_TEXT_LENGTH
    {
        return E_INVALIDARG;
    }
    let uri = from_wide(psz_uri);
    let local = from_wide(psz_name);
    let entry = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        match st.add_name_to_namespace(&uri, &local) {
            Ok(e) => e,
            Err(hr) => return hr,
        }
    };
    if !pp_name.is_null() {
        let name_ptr =
            WSDAllocateLinkedMemory(std::ptr::null_mut(), std::mem::size_of::<WSDXML_NAME>())
                as *mut WSDXML_NAME;
        if name_ptr.is_null() {
            return E_OUTOFMEMORY;
        }
        let sp = dup_namespace_linked(
            name_ptr as *mut c_void,
            &entry.uri,
            &entry.preferred_prefix,
            entry.encoding,
        );
        let loc = dup_wide_linked(name_ptr as *mut c_void, &local);
        if sp.is_null() || loc.is_null() {
            WSDFreeLinkedMemory(name_ptr as *mut c_void);
            return E_OUTOFMEMORY;
        }
        std::ptr::write_unaligned(
            name_ptr,
            WSDXML_NAME {
                Space: sp,
                LocalName: loc,
            },
        );
        std::ptr::write_unaligned(pp_name, name_ptr);
    }
    S_OK
}

unsafe extern "win64" fn xml_ctx_set_namespaces(
    this: *mut ComObj<XmlContextInner>,
    p_namespaces: *const *const WSDXML_NAMESPACE,
    w_namespaces_count: WORD,
    _b_layer_number: BYTE,
) -> HRESULT {
    if this.is_null() || (w_namespaces_count > 0 && p_namespaces.is_null()) {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..w_namespaces_count as usize {
        let ns_ptr = std::ptr::read_unaligned(p_namespaces.add(i));
        if ns_ptr.is_null() {
            continue;
        }
        let ns = std::ptr::read_unaligned(ns_ptr);
        if ns.Uri.is_null() {
            continue;
        }
        let uri = from_wide(ns.Uri);
        let pfx = if ns.PreferredPrefix.is_null() {
            String::new()
        } else {
            from_wide(ns.PreferredPrefix)
        };
        let _ = st.add_namespace(&uri, &pfx);
        if !ns.Names.is_null() {
            for j in 0..ns.NamesCount as usize {
                let nm = std::ptr::read_unaligned(ns.Names.add(j));
                if !nm.LocalName.is_null() {
                    let _ = st.add_name_to_namespace(&uri, &from_wide(nm.LocalName));
                }
            }
        }
    }
    S_OK
}

unsafe extern "win64" fn xml_ctx_set_types(
    this: *mut ComObj<XmlContextInner>,
    p_types: *const *const WSDXML_TYPE,
    dw_types_count: DWORD,
    _b_layer_number: BYTE,
) -> HRESULT {
    if this.is_null() || (dw_types_count > 0 && p_types.is_null()) {
        return E_INVALIDARG;
    }
    S_OK
}

fn xml_ctx_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            xml_ctx_qi as *const () as usize,
            com_add_ref::<XmlContextInner> as *const () as usize,
            com_release::<XmlContextInner> as *const () as usize,
            xml_ctx_add_namespace as *const () as usize,
            xml_ctx_add_name_to_namespace as *const () as usize,
            xml_ctx_set_namespaces as *const () as usize,
            xml_ctx_set_types as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn WSDXMLCreateContext(pp_context: *mut *mut c_void) -> HRESULT {
    if pp_context.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_context);
    let obj = ComObj::new(
        xml_ctx_vtbl(),
        XmlContextInner {
            state: Mutex::new(XmlContextState {
                namespaces: Vec::new(),
                next_unknown_prefix: 0,
            }),
        },
    );
    std::ptr::write_unaligned(pp_context, obj as *mut c_void);
    S_OK
}

unsafe fn register_default_wsd_namespaces(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    for (uri, pfx) in [
        (SOAP_ENVELOPE_NS, "soap"),
        (WS_ADDRESSING_NS, "wsa"),
        (WS_DISCOVERY_NS, "wsd"),
    ] {
        let u = to_wide_z(uri);
        let p = to_wide_z(pfx);
        let _ = crate::com::com_call_slot(
            ctx,
            3, // AddNamespace
            u.as_ptr() as u64,
            p.as_ptr() as u64,
            0,
        );
    }
}

// ---------------------------------------------------------------------------
// 3. Transport Addressing: IWSDUdpAddress & IWSDHttpAddress
// ---------------------------------------------------------------------------

struct UdpAddrState {
    sockaddr: [u8; SOCKADDR_STORAGE_SIZE],
    port: WORD,
    message_type: u32,
    exclusive: bool,
    ttl: DWORD,
    alias: Option<Guid>,
    /// Stable cached UTF-16 strings updated only when `sockaddr` changes (read-only getters
    /// never reallocate or drop previously returned `LPCWSTR` buffers).
    cached_addr_unsafe: Option<Box<[u16]>>,
    cached_addr_safe: Option<Box<[u16]>>,
}

impl Default for UdpAddrState {
    fn default() -> Self {
        Self {
            sockaddr: [0u8; SOCKADDR_STORAGE_SIZE],
            port: 0,
            message_type: WSD_UDP_ONE_WAY,
            exclusive: false,
            ttl: 1,
            alias: None,
            cached_addr_unsafe: None,
            cached_addr_safe: None,
        }
    }
}

impl UdpAddrState {
    fn set_sockaddr_and_refresh(&mut self, sa: [u8; SOCKADDR_STORAGE_SIZE]) {
        if self.sockaddr == sa {
            return;
        }
        self.sockaddr = sa;
        let next_unsafe = format_win_sockaddr(&self.sockaddr, false)
            .map(|s| to_wide_z(&s).into_boxed_slice());
        if self.cached_addr_unsafe != next_unsafe {
            self.cached_addr_unsafe = next_unsafe;
        }
        let next_safe = format_win_sockaddr(&self.sockaddr, true)
            .map(|s| to_wide_z(&s).into_boxed_slice());
        if self.cached_addr_safe != next_safe {
            self.cached_addr_safe = next_safe;
        }
    }
}

struct UdpAddrInner {
    state: Mutex<UdpAddrState>,
}

fn format_win_sockaddr(sa: &[u8; SOCKADDR_STORAGE_SIZE], f_safe: bool) -> Option<String> {
    let family = u16::from_le_bytes([sa[0], sa[1]]);
    match family {
        WIN_AF_INET => {
            let port = u16::from_be_bytes([sa[2], sa[3]]);
            let ip = Ipv4Addr::new(sa[4], sa[5], sa[6], sa[7]);
            if port != 0 {
                Some(format!("{ip}:{port}"))
            } else {
                Some(ip.to_string())
            }
        }
        WIN_AF_INET6 => {
            let port = u16::from_be_bytes([sa[2], sa[3]]);
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&sa[8..24]);
            let ip = Ipv6Addr::from(octets);
            let scope = u32::from_le_bytes([sa[24], sa[25], sa[26], sa[27]]);
            let mut body = ip.to_string();
            if f_safe && scope != 0 {
                body.push('%');
                body.push_str(&scope.to_string());
            }
            if port != 0 {
                Some(format!("[{body}]:{port}"))
            } else {
                Some(body)
            }
        }
        _ => None,
    }
}

fn parse_udp_transport_address(s: &str) -> Result<[u8; SOCKADDR_STORAGE_SIZE], HRESULT> {
    let mut sa = [0u8; SOCKADDR_STORAGE_SIZE];
    // 1. Plain IPv4 (no port permitted here — matches Windows/Wine GetAddrInfoW behavior)
    if let Ok(v4) = s.parse::<Ipv4Addr>() {
        sa[0..2].copy_from_slice(&WIN_AF_INET.to_le_bytes());
        sa[4..8].copy_from_slice(&v4.octets());
        return Ok(sa);
    }
    // 2. Bracketed IPv6 with optional `:port`, e.g. `[aabb:cd::abc:567]:124`
    if let Some(rest) = s.strip_prefix('[') {
        if let Some((addr_part, tail)) = rest.split_once(']') {
            let port: u16 = if tail.is_empty() {
                0
            } else if let Some(p_str) = tail.strip_prefix(':') {
                p_str.parse::<u16>().map_err(|_| HRESULT_WSAHOST_NOT_FOUND)?
            } else {
                return Err(HRESULT_WSAHOST_NOT_FOUND);
            };
            let (ip_str, scope) = match addr_part.split_once('%') {
                Some((ip, sc)) => (ip, sc.parse::<u32>().unwrap_or(0)),
                None => (addr_part, 0),
            };
            let v6 = ip_str.parse::<Ipv6Addr>().map_err(|_| HRESULT_WSAHOST_NOT_FOUND)?;
            sa[0..2].copy_from_slice(&WIN_AF_INET6.to_le_bytes());
            sa[2..4].copy_from_slice(&port.to_be_bytes());
            sa[8..24].copy_from_slice(&v6.octets());
            sa[24..28].copy_from_slice(&scope.to_le_bytes());
            return Ok(sa);
        }
    }
    // 3. Plain IPv6 (with optional `%scope`)
    let (ip_str, scope) = match s.split_once('%') {
        Some((ip, sc)) => (ip, sc.parse::<u32>().unwrap_or(0)),
        None => (s, 0),
    };
    if let Ok(v6) = ip_str.parse::<Ipv6Addr>() {
        sa[0..2].copy_from_slice(&WIN_AF_INET6.to_le_bytes());
        sa[8..24].copy_from_slice(&v6.octets());
        sa[24..28].copy_from_slice(&scope.to_le_bytes());
        return Ok(sa);
    }
    Err(HRESULT_WSAHOST_NOT_FOUND)
}

unsafe extern "win64" fn udp_addr_qi(
    this: *mut ComObj<UdpAddrInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IWSDUdpAddress, IID_IWSDTransportAddress, IID_IWSDAddress],
    )
}

unsafe extern "win64" fn udp_addr_serialize(
    this: *mut ComObj<UdpAddrInner>,
    psz_buffer: LPWSTR,
    cch_length: DWORD,
    f_safe: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if psz_buffer.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut text) = format_win_sockaddr(&st.sockaddr, f_safe != FALSE) else {
        return E_FAIL;
    };
    if st.port != 0 && !text.contains("]:") {
        let family = u16::from_le_bytes([st.sockaddr[0], st.sockaddr[1]]);
        if family == WIN_AF_INET && !text.contains(':') {
            text = format!("{text}:{}", st.port);
        } else if family == WIN_AF_INET6 && !text.starts_with('[') {
            text = format!("[{text}]:{}", st.port);
        }
    }
    let wide = to_wide_z(&text);
    if (cch_length as usize) < wide.len() {
        return 0x8007_007Au32 as HRESULT; // HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER)
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, psz_buffer as *mut u8, wide.len() * 2);
    S_OK
}

unsafe extern "win64" fn udp_addr_deserialize(
    this: *mut ComObj<UdpAddrInner>,
    psz_buffer: LPCWSTR,
) -> HRESULT {
    if this.is_null() || psz_buffer.is_null() {
        return E_INVALIDARG;
    }
    let s = from_wide(psz_buffer);
    let mut sa = match parse_udp_transport_address(&s) {
        Ok(v) => v,
        Err(_) => {
            // Try `ipv4:port`
            if let Some((ip_s, port_s)) = s.rsplit_once(':') {
                if let (Ok(v4), Ok(port)) = (ip_s.parse::<Ipv4Addr>(), port_s.parse::<u16>()) {
                    let mut out = [0u8; SOCKADDR_STORAGE_SIZE];
                    out[0..2].copy_from_slice(&WIN_AF_INET.to_le_bytes());
                    out[2..4].copy_from_slice(&port.to_be_bytes());
                    out[4..8].copy_from_slice(&v4.octets());
                    out
                } else {
                    return E_INVALIDARG;
                }
            } else {
                return E_INVALIDARG;
            }
        }
    };
    let port = u16::from_be_bytes([sa[2], sa[3]]);
    if port != 0 {
        // Keep port synchronized on the object as well
        sa[2..4].copy_from_slice(&port.to_be_bytes());
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.set_sockaddr_and_refresh(sa);
    if port != 0 {
        st.port = port;
    }
    S_OK
}

unsafe extern "win64" fn udp_addr_get_port(
    this: *mut ComObj<UdpAddrInner>,
    pw_port: *mut WORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pw_port.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pw_port, st.port);
    S_OK
}

unsafe extern "win64" fn udp_addr_set_port(
    this: *mut ComObj<UdpAddrInner>,
    w_port: WORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.port = w_port;
    S_OK
}

unsafe extern "win64" fn udp_addr_get_transport_address_ex(
    this: *mut ComObj<UdpAddrInner>,
    f_safe: BOOL,
    ppsz_address: *mut LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if ppsz_address.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let ptr = if f_safe != FALSE {
        st.cached_addr_safe.as_ref().map_or(std::ptr::null(), |b| b.as_ptr())
    } else {
        st.cached_addr_unsafe.as_ref().map_or(std::ptr::null(), |b| b.as_ptr())
    };
    std::ptr::write_unaligned(ppsz_address, ptr);
    S_OK
}

unsafe extern "win64" fn udp_addr_get_transport_address(
    this: *mut ComObj<UdpAddrInner>,
    ppsz_address: *mut LPCWSTR,
) -> HRESULT {
    udp_addr_get_transport_address_ex(this, FALSE, ppsz_address)
}

unsafe extern "win64" fn udp_addr_set_transport_address(
    this: *mut ComObj<UdpAddrInner>,
    psz_address: LPCWSTR,
) -> HRESULT {
    if this.is_null() || psz_address.is_null() {
        return E_INVALIDARG;
    }
    let s = from_wide(psz_address);
    let sa = match parse_udp_transport_address(&s) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.set_sockaddr_and_refresh(sa);
    S_OK
}

unsafe extern "win64" fn udp_addr_set_sockaddr(
    this: *mut ComObj<UdpAddrInner>,
    p_sock_addr: *const u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_sock_addr.is_null() {
        return E_POINTER;
    }
    let mut buf = [0u8; SOCKADDR_STORAGE_SIZE];
    std::ptr::copy_nonoverlapping(p_sock_addr, buf.as_mut_ptr(), SOCKADDR_STORAGE_SIZE);
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.set_sockaddr_and_refresh(buf);
    S_OK
}

unsafe extern "win64" fn udp_addr_get_sockaddr(
    this: *mut ComObj<UdpAddrInner>,
    p_sock_addr: *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_sock_addr.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let family = u16::from_le_bytes([st.sockaddr[0], st.sockaddr[1]]);
    if family != WIN_AF_INET && family != WIN_AF_INET6 {
        return E_FAIL;
    }
    std::ptr::copy_nonoverlapping(st.sockaddr.as_ptr(), p_sock_addr, SOCKADDR_STORAGE_SIZE);
    S_OK
}

unsafe extern "win64" fn udp_addr_set_exclusive(
    this: *mut ComObj<UdpAddrInner>,
    f_exclusive: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.exclusive = f_exclusive != FALSE;
    S_OK
}

unsafe extern "win64" fn udp_addr_get_exclusive(this: *mut ComObj<UdpAddrInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.exclusive { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn udp_addr_set_message_type(
    this: *mut ComObj<UdpAddrInner>,
    message_type: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.message_type = message_type;
    S_OK
}

unsafe extern "win64" fn udp_addr_get_message_type(
    this: *mut ComObj<UdpAddrInner>,
    p_message_type: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_message_type.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_message_type, st.message_type);
    S_OK
}

unsafe extern "win64" fn udp_addr_set_ttl(
    this: *mut ComObj<UdpAddrInner>,
    dw_ttl: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.ttl = dw_ttl;
    S_OK
}

unsafe extern "win64" fn udp_addr_get_ttl(
    this: *mut ComObj<UdpAddrInner>,
    pdw_ttl: *mut DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdw_ttl.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pdw_ttl, st.ttl);
    S_OK
}

unsafe extern "win64" fn udp_addr_set_alias(
    this: *mut ComObj<UdpAddrInner>,
    p_alias: *const Guid,
) -> HRESULT {
    if this.is_null() || p_alias.is_null() {
        return E_INVALIDARG;
    }
    let g = std::ptr::read_unaligned(p_alias);
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.alias = Some(g);
    S_OK
}

unsafe extern "win64" fn udp_addr_get_alias(
    this: *mut ComObj<UdpAddrInner>,
    p_alias: *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_alias.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    match st.alias {
        Some(g) => {
            std::ptr::write_unaligned(p_alias, g);
            S_OK
        }
        None => E_FAIL,
    }
}

fn udp_addr_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 20]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            udp_addr_qi as *const () as usize,
            com_add_ref::<UdpAddrInner> as *const () as usize,
            com_release::<UdpAddrInner> as *const () as usize,
            udp_addr_serialize as *const () as usize,
            udp_addr_deserialize as *const () as usize,
            udp_addr_get_port as *const () as usize,
            udp_addr_set_port as *const () as usize,
            udp_addr_get_transport_address as *const () as usize,
            udp_addr_get_transport_address_ex as *const () as usize,
            udp_addr_set_transport_address as *const () as usize,
            udp_addr_set_sockaddr as *const () as usize,
            udp_addr_get_sockaddr as *const () as usize,
            udp_addr_set_exclusive as *const () as usize,
            udp_addr_get_exclusive as *const () as usize,
            udp_addr_set_message_type as *const () as usize,
            udp_addr_get_message_type as *const () as usize,
            udp_addr_set_ttl as *const () as usize,
            udp_addr_get_ttl as *const () as usize,
            udp_addr_set_alias as *const () as usize,
            udp_addr_get_alias as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn WSDCreateUdpAddress(pp_address: *mut *mut c_void) -> HRESULT {
    if pp_address.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_address);
    let obj = ComObj::new(
        udp_addr_vtbl(),
        UdpAddrInner {
            state: Mutex::new(UdpAddrState::default()),
        },
    );
    std::ptr::write_unaligned(pp_address, obj as *mut c_void);
    S_OK
}

// --- IWSDHttpAddress COM object ---

struct HttpAddrState {
    host: Option<Box<[u16]>>,
    host_str: String,
    port: WORD,
    secure: bool,
    path: Option<Box<[u16]>>,
    path_str: String,
}

impl Default for HttpAddrState {
    fn default() -> Self {
        Self {
            host: None,
            host_str: String::new(),
            port: 80,
            secure: false,
            path: None,
            path_str: String::new(),
        }
    }
}

struct HttpAddrInner {
    state: Mutex<HttpAddrState>,
}

unsafe extern "win64" fn http_addr_qi(
    this: *mut ComObj<HttpAddrInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IWSDHttpAddress, IID_IWSDTransportAddress, IID_IWSDAddress],
    )
}

unsafe extern "win64" fn http_addr_serialize(
    this: *mut ComObj<HttpAddrInner>,
    psz_buffer: LPWSTR,
    cch_length: DWORD,
    _f_safe: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if psz_buffer.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.host_str.is_empty() {
        return E_FAIL;
    }
    let scheme = if st.secure { "https" } else { "http" };
    let host_fmt = if st.host_str.contains(':') && !st.host_str.starts_with('[') {
        format!("[{}]", st.host_str)
    } else {
        st.host_str.clone()
    };
    let path = if st.path_str.is_empty() {
        "/".to_string()
    } else if st.path_str.starts_with('/') {
        st.path_str.clone()
    } else {
        format!("/{}", st.path_str)
    };
    let url = format!("{scheme}://{host_fmt}:{}{path}", st.port);
    let wide = to_wide_z(&url);
    if (cch_length as usize) < wide.len() {
        return 0x8007_007Au32 as HRESULT;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, psz_buffer as *mut u8, wide.len() * 2);
    S_OK
}

unsafe extern "win64" fn http_addr_deserialize(
    this: *mut ComObj<HttpAddrInner>,
    psz_buffer: LPCWSTR,
) -> HRESULT {
    if this.is_null() || psz_buffer.is_null() {
        return E_INVALIDARG;
    }
    let raw = from_wide(psz_buffer);
    let (secure, rest) = if let Some(r) = raw.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = raw.strip_prefix("http://") {
        (false, r)
    } else {
        return E_INVALIDARG;
    };
    let (authority, path_part) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{p}")),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        return E_INVALIDARG;
    }
    let default_port = if secure { 443 } else { 80 };
    let (host, port) = if let Some(after_lbrack) = authority.strip_prefix('[') {
        let Some((ipv6, tail)) = after_lbrack.split_once(']') else {
            return E_INVALIDARG;
        };
        let p = if let Some(ps) = tail.strip_prefix(':') {
            ps.parse::<u16>().map_err(|_| E_INVALIDARG)
        } else if tail.is_empty() {
            Ok(default_port)
        } else {
            Err(E_INVALIDARG)
        };
        match p {
            Ok(port) => (ipv6.to_string(), port),
            Err(hr) => return hr,
        }
    } else if let Some((h, ps)) = authority.rsplit_once(':') {
        let Ok(port) = ps.parse::<u16>() else {
            return E_INVALIDARG;
        };
        (h.to_string(), port)
    } else {
        (authority.to_string(), default_port)
    };
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.secure = secure;
    st.port = port;
    st.host_str = host.clone();
    st.host = Some(to_wide_z(&host).into_boxed_slice());
    st.path_str = path_part.clone();
    st.path = Some(to_wide_z(&path_part).into_boxed_slice());
    S_OK
}

unsafe extern "win64" fn http_addr_get_port(
    this: *mut ComObj<HttpAddrInner>,
    pw_port: *mut WORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pw_port.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pw_port, st.port);
    S_OK
}

unsafe extern "win64" fn http_addr_set_port(
    this: *mut ComObj<HttpAddrInner>,
    w_port: WORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.port = w_port;
    S_OK
}

unsafe extern "win64" fn http_addr_get_transport_address_ex(
    this: *mut ComObj<HttpAddrInner>,
    _f_safe: BOOL,
    ppsz_address: *mut LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if ppsz_address.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let ptr = st.host.as_ref().map_or(std::ptr::null(), |b| b.as_ptr());
    std::ptr::write_unaligned(ppsz_address, ptr);
    S_OK
}

unsafe extern "win64" fn http_addr_get_transport_address(
    this: *mut ComObj<HttpAddrInner>,
    ppsz_address: *mut LPCWSTR,
) -> HRESULT {
    http_addr_get_transport_address_ex(this, FALSE, ppsz_address)
}

unsafe extern "win64" fn http_addr_set_transport_address(
    this: *mut ComObj<HttpAddrInner>,
    psz_address: LPCWSTR,
) -> HRESULT {
    if this.is_null() || psz_address.is_null() {
        return E_INVALIDARG;
    }
    let s = from_wide(psz_address);
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.host_str = s.clone();
    st.host = Some(to_wide_z(&s).into_boxed_slice());
    S_OK
}

unsafe extern "win64" fn http_addr_get_secure(this: *mut ComObj<HttpAddrInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.secure { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn http_addr_set_secure(
    this: *mut ComObj<HttpAddrInner>,
    f_secure: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.secure = f_secure != FALSE;
    S_OK
}

unsafe extern "win64" fn http_addr_get_path(
    this: *mut ComObj<HttpAddrInner>,
    ppsz_path: *mut LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if ppsz_path.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let ptr = st.path.as_ref().map_or(std::ptr::null(), |b| b.as_ptr());
    std::ptr::write_unaligned(ppsz_path, ptr);
    S_OK
}

unsafe extern "win64" fn http_addr_set_path(
    this: *mut ComObj<HttpAddrInner>,
    psz_path: LPCWSTR,
) -> HRESULT {
    if this.is_null() || psz_path.is_null() {
        return E_INVALIDARG;
    }
    let s = from_wide(psz_path);
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.path_str = s.clone();
    st.path = Some(to_wide_z(&s).into_boxed_slice());
    S_OK
}

fn http_addr_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            http_addr_qi as *const () as usize,
            com_add_ref::<HttpAddrInner> as *const () as usize,
            com_release::<HttpAddrInner> as *const () as usize,
            http_addr_serialize as *const () as usize,
            http_addr_deserialize as *const () as usize,
            http_addr_get_port as *const () as usize,
            http_addr_set_port as *const () as usize,
            http_addr_get_transport_address as *const () as usize,
            http_addr_get_transport_address_ex as *const () as usize,
            http_addr_set_transport_address as *const () as usize,
            http_addr_get_secure as *const () as usize,
            http_addr_set_secure as *const () as usize,
            http_addr_get_path as *const () as usize,
            http_addr_set_path as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn WSDCreateHttpAddress(pp_address: *mut *mut c_void) -> HRESULT {
    if pp_address.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_address);
    let obj = ComObj::new(
        http_addr_vtbl(),
        HttpAddrInner {
            state: Mutex::new(HttpAddrState::default()),
        },
    );
    std::ptr::write_unaligned(pp_address, obj as *mut c_void);
    S_OK
}

// ---------------------------------------------------------------------------
// 4. Message Parameters: IWSDUdpMessageParameters & IWSDHttpMessageParameters
// ---------------------------------------------------------------------------

struct UdpMsgParamsState {
    local_address: Option<Arc<ComPtr>>,
    remote_address: Option<Arc<ComPtr>>,
    retransmit: WSDUdpRetransmitParams,
}

struct UdpMsgParamsInner {
    state: Mutex<UdpMsgParamsState>,
}

impl Drop for UdpMsgParamsInner {
    fn drop(&mut self) {
        let (local, remote) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.local_address.take(), st.remote_address.take())
        };
        drop(local);
        drop(remote);
    }
}

unsafe extern "win64" fn udp_mp_qi(
    this: *mut ComObj<UdpMsgParamsInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IWSDUdpMessageParameters, IID_IWSDMessageParameters],
    )
}

unsafe extern "win64" fn udp_mp_get_local_address(
    this: *mut ComObj<UdpMsgParamsInner>,
    pp_address: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp_address.is_null() {
        return E_POINTER;
    }
    let guard = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.local_address.clone()
    };
    let Some(guard) = guard else {
        return E_ABORT;
    };
    let ptr = guard.as_ptr();
    com_call_add_ref(ptr);
    drop(guard);
    std::ptr::write_unaligned(pp_address, ptr);
    S_OK
}

unsafe extern "win64" fn udp_mp_set_local_address(
    this: *mut ComObj<UdpMsgParamsInner>,
    p_address: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(p_address).map(Arc::new) else {
        return E_POINTER;
    };
    let old = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.local_address.replace(retained)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn udp_mp_get_remote_address(
    this: *mut ComObj<UdpMsgParamsInner>,
    pp_address: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp_address.is_null() {
        return E_POINTER;
    }
    let guard = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.remote_address.clone()
    };
    let Some(guard) = guard else {
        return E_ABORT;
    };
    let ptr = guard.as_ptr();
    com_call_add_ref(ptr);
    drop(guard);
    std::ptr::write_unaligned(pp_address, ptr);
    S_OK
}

unsafe extern "win64" fn udp_mp_set_remote_address(
    this: *mut ComObj<UdpMsgParamsInner>,
    p_address: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(p_address).map(Arc::new) else {
        return E_POINTER;
    };
    let old = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.remote_address.replace(retained)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn udp_mp_get_lower_parameters(
    _this: *mut ComObj<UdpMsgParamsInner>,
    pp_tx_params: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_tx_params);
    E_NOTIMPL
}

unsafe extern "win64" fn udp_mp_set_retransmit_params(
    this: *mut ComObj<UdpMsgParamsInner>,
    p_params: *const WSDUdpRetransmitParams,
) -> HRESULT {
    if this.is_null() || p_params.is_null() {
        return E_INVALIDARG;
    }
    let val = std::ptr::read_unaligned(p_params);
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.retransmit = val;
    S_OK
}

unsafe extern "win64" fn udp_mp_get_retransmit_params(
    this: *mut ComObj<UdpMsgParamsInner>,
    p_params: *mut WSDUdpRetransmitParams,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_params.is_null() {
        return E_POINTER;
    }
    let val = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.retransmit
    };
    std::ptr::write_unaligned(p_params, val);
    S_OK
}

fn udp_mp_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            udp_mp_qi as *const () as usize,
            com_add_ref::<UdpMsgParamsInner> as *const () as usize,
            com_release::<UdpMsgParamsInner> as *const () as usize,
            udp_mp_get_local_address as *const () as usize,
            udp_mp_set_local_address as *const () as usize,
            udp_mp_get_remote_address as *const () as usize,
            udp_mp_set_remote_address as *const () as usize,
            udp_mp_get_lower_parameters as *const () as usize,
            udp_mp_set_retransmit_params as *const () as usize,
            udp_mp_get_retransmit_params as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn WSDCreateUdpMessageParameters(pp_tx_params: *mut *mut c_void) -> HRESULT {
    if pp_tx_params.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_tx_params);
    let obj = ComObj::new(
        udp_mp_vtbl(),
        UdpMsgParamsInner {
            state: Mutex::new(UdpMsgParamsState {
                local_address: None,
                remote_address: None,
                retransmit: WSDUdpRetransmitParams {
                    ulSendDelay: 0,
                    ulRepeat: 1,
                    ulRepeatMinDelay: 50,
                    ulRepeatMaxDelay: 250,
                    ulRepeatUpperDelay: 450,
                },
            }),
        },
    );
    std::ptr::write_unaligned(pp_tx_params, obj as *mut c_void);
    S_OK
}

// --- IWSDHttpMessageParameters COM object ---

#[derive(Default)]
struct HttpMsgParamsState {
    local_address: Option<Arc<ComPtr>>,
    remote_address: Option<Arc<ComPtr>>,
    inbound_headers: Option<Box<[u16]>>,
    outbound_headers: Option<Box<[u16]>>,
    id: Option<Box<[u16]>>,
    context: Option<Arc<ComPtr>>,
}

struct HttpMsgParamsInner {
    state: Mutex<HttpMsgParamsState>,
}

impl Drop for HttpMsgParamsInner {
    fn drop(&mut self) {
        let (local, remote, context) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                st.local_address.take(),
                st.remote_address.take(),
                st.context.take(),
            )
        };
        drop(local);
        drop(remote);
        drop(context);
    }
}

unsafe extern "win64" fn http_mp_qi(
    this: *mut ComObj<HttpMsgParamsInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IWSDHttpMessageParameters, IID_IWSDMessageParameters],
    )
}

unsafe extern "win64" fn http_mp_get_local(
    this: *mut ComObj<HttpMsgParamsInner>,
    pp: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp.is_null() {
        return E_POINTER;
    }
    let guard = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.local_address.clone()
    };
    let Some(guard) = guard else {
        return E_ABORT;
    };
    let ptr = guard.as_ptr();
    com_call_add_ref(ptr);
    drop(guard);
    std::ptr::write_unaligned(pp, ptr);
    S_OK
}

unsafe extern "win64" fn http_mp_set_local(
    this: *mut ComObj<HttpMsgParamsInner>,
    p: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(p).map(Arc::new) else {
        return E_POINTER;
    };
    let old = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.local_address.replace(retained)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn http_mp_get_remote(
    this: *mut ComObj<HttpMsgParamsInner>,
    pp: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp.is_null() {
        return E_POINTER;
    }
    let guard = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.remote_address.clone()
    };
    let Some(guard) = guard else {
        return E_ABORT;
    };
    let ptr = guard.as_ptr();
    com_call_add_ref(ptr);
    drop(guard);
    std::ptr::write_unaligned(pp, ptr);
    S_OK
}

unsafe extern "win64" fn http_mp_set_remote(
    this: *mut ComObj<HttpMsgParamsInner>,
    p: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(p).map(Arc::new) else {
        return E_POINTER;
    };
    let old = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.remote_address.replace(retained)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn http_mp_get_lower(
    _this: *mut ComObj<HttpMsgParamsInner>,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    E_NOTIMPL
}

unsafe extern "win64" fn http_mp_set_inbound_headers(
    this: *mut ComObj<HttpMsgParamsInner>,
    psz_headers: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.inbound_headers = if psz_headers.is_null() {
        None
    } else {
        Some(to_wide_z(&from_wide(psz_headers)).into_boxed_slice())
    };
    S_OK
}

unsafe extern "win64" fn http_mp_get_inbound_headers(
    this: *mut ComObj<HttpMsgParamsInner>,
    ppsz_headers: *mut LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if ppsz_headers.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(
        ppsz_headers,
        st.inbound_headers.as_ref().map_or(std::ptr::null(), |b| b.as_ptr()),
    );
    S_OK
}

unsafe extern "win64" fn http_mp_set_outbound_headers(
    this: *mut ComObj<HttpMsgParamsInner>,
    psz_headers: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.outbound_headers = if psz_headers.is_null() {
        None
    } else {
        Some(to_wide_z(&from_wide(psz_headers)).into_boxed_slice())
    };
    S_OK
}

unsafe extern "win64" fn http_mp_get_outbound_headers(
    this: *mut ComObj<HttpMsgParamsInner>,
    ppsz_headers: *mut LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if ppsz_headers.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(
        ppsz_headers,
        st.outbound_headers.as_ref().map_or(std::ptr::null(), |b| b.as_ptr()),
    );
    S_OK
}

unsafe extern "win64" fn http_mp_set_id(
    this: *mut ComObj<HttpMsgParamsInner>,
    psz_id: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.id = if psz_id.is_null() {
        None
    } else {
        Some(to_wide_z(&from_wide(psz_id)).into_boxed_slice())
    };
    S_OK
}

unsafe extern "win64" fn http_mp_get_id(
    this: *mut ComObj<HttpMsgParamsInner>,
    ppsz_id: *mut LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if ppsz_id.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(
        ppsz_id,
        st.id.as_ref().map_or(std::ptr::null(), |b| b.as_ptr()),
    );
    S_OK
}

unsafe extern "win64" fn http_mp_set_context(
    this: *mut ComObj<HttpMsgParamsInner>,
    p_context: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = ComPtr::retain(p_context).map(Arc::new);
    let old = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.context, retained)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn http_mp_get_context(
    this: *mut ComObj<HttpMsgParamsInner>,
    pp_context: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp_context.is_null() {
        return E_POINTER;
    }
    let guard = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.context.clone()
    };
    if let Some(guard) = guard {
        let ptr = guard.as_ptr();
        com_call_add_ref(ptr);
        drop(guard);
        std::ptr::write_unaligned(pp_context, ptr);
    } else {
        write_null_out(pp_context);
    }
    S_OK
}

unsafe extern "win64" fn http_mp_clear(this: *mut ComObj<HttpMsgParamsInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let old_ctx = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.inbound_headers = None;
        st.outbound_headers = None;
        st.id = None;
        st.context.take()
    };
    drop(old_ctx);
    S_OK
}

fn http_mp_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            http_mp_qi as *const () as usize,
            com_add_ref::<HttpMsgParamsInner> as *const () as usize,
            com_release::<HttpMsgParamsInner> as *const () as usize,
            http_mp_get_local as *const () as usize,
            http_mp_set_local as *const () as usize,
            http_mp_get_remote as *const () as usize,
            http_mp_set_remote as *const () as usize,
            http_mp_get_lower as *const () as usize,
            http_mp_set_inbound_headers as *const () as usize,
            http_mp_get_inbound_headers as *const () as usize,
            http_mp_set_outbound_headers as *const () as usize,
            http_mp_get_outbound_headers as *const () as usize,
            http_mp_set_id as *const () as usize,
            http_mp_get_id as *const () as usize,
            http_mp_set_context as *const () as usize,
            http_mp_get_context as *const () as usize,
            http_mp_clear as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn WSDCreateHttpMessageParameters(pp_tx_params: *mut *mut c_void) -> HRESULT {
    if pp_tx_params.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_tx_params);
    let obj = ComObj::new(
        http_mp_vtbl(),
        HttpMsgParamsInner {
            state: Mutex::new(HttpMsgParamsState::default()),
        },
    );
    std::ptr::write_unaligned(pp_tx_params, obj as *mut c_void);
    S_OK
}

// ---------------------------------------------------------------------------
// 5. WS-Discovery Publisher & Provider COM objects
// ---------------------------------------------------------------------------

struct PublishedRecord {
    _metadata_version: ULONGLONG,
    _instance_id: ULONGLONG,
    _message_number: ULONGLONG,
}

struct DiscoveryPublisherState {
    xml_context: Option<Arc<ComPtr>>,
    address_family: DWORD,
    started: bool,
    sinks: Vec<Arc<ComPtr>>,
    scope_rules: Vec<Arc<ComPtr>>,
    published: HashMap<String, PublishedRecord>,
}

struct DiscoveryPublisherInner {
    state: Mutex<DiscoveryPublisherState>,
}

impl Drop for DiscoveryPublisherInner {
    fn drop(&mut self) {
        let (ctx, sinks, rules) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                st.xml_context.take(),
                std::mem::take(&mut st.sinks),
                std::mem::take(&mut st.scope_rules),
            )
        };
        drop(sinks);
        drop(rules);
        drop(ctx);
    }
}

unsafe fn is_name_in_list(name: *const WSDXML_NAME, list: *const WSD_NAME_LIST) -> bool {
    if name.is_null() {
        return false;
    }
    let needle = std::ptr::read_unaligned(name);
    if needle.LocalName.is_null() || needle.Space.is_null() {
        return false;
    }
    let needle_local = from_wide(needle.LocalName);
    let needle_sp = std::ptr::read_unaligned(needle.Space);
    let needle_pfx = if needle_sp.PreferredPrefix.is_null() {
        String::new()
    } else {
        from_wide(needle_sp.PreferredPrefix)
    };

    let mut cur = list;
    while !cur.is_null() {
        let node = std::ptr::read_unaligned(cur);
        if !node.Element.is_null() {
            let el = std::ptr::read_unaligned(node.Element);
            if !el.LocalName.is_null() && !el.Space.is_null() {
                let sp = std::ptr::read_unaligned(el.Space);
                let pfx = if sp.PreferredPrefix.is_null() {
                    String::new()
                } else {
                    from_wide(sp.PreferredPrefix)
                };
                if from_wide(el.LocalName) == needle_local && pfx == needle_pfx {
                    return true;
                }
            }
        }
        cur = node.Next;
    }
    false
}

unsafe extern "win64" fn pub_qi(
    this: *mut ComObj<DiscoveryPublisherInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWSDiscoveryPublisher])
}

unsafe extern "win64" fn pub_set_address_family(
    this: *mut ComObj<DiscoveryPublisherInner>,
    dw_address_family: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.address_family != 0 {
        return STG_E_INVALIDFUNCTION;
    }
    if dw_address_family == WSDAPI_ADDRESSFAMILY_IPV4
        || dw_address_family == WSDAPI_ADDRESSFAMILY_IPV6
        || dw_address_family == (WSDAPI_ADDRESSFAMILY_IPV4 | WSDAPI_ADDRESSFAMILY_IPV6)
    {
        st.address_family = dw_address_family;
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn pub_register_sink(
    this: *mut ComObj<DiscoveryPublisherInner>,
    p_sink: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(p_sink).map(Arc::new) else {
        return E_INVALIDARG;
    };
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.sinks.push(retained);
    st.started = true;
    S_OK
}

unsafe extern "win64" fn pub_unregister_sink(
    this: *mut ComObj<DiscoveryPublisherInner>,
    p_sink: *mut c_void,
) -> HRESULT {
    if this.is_null() || p_sink.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = st.sinks.iter().position(|s| s.as_ptr() == p_sink) {
            Some(st.sinks.remove(pos))
        } else {
            None
        }
    };
    if removed.is_some() {
        drop(removed);
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn pub_publish(
    this: *mut ComObj<DiscoveryPublisherInner>,
    psz_id: LPCWSTR,
    ull_metadata_version: ULONGLONG,
    ull_instance_id: ULONGLONG,
    ull_message_number: ULONGLONG,
    psz_session_id: LPCWSTR,
    p_types_list: *const WSD_NAME_LIST,
    p_scopes_list: *const WSD_URI_LIST,
    p_xaddrs_list: *const WSD_URI_LIST,
) -> HRESULT {
    pub_publish_ex(
        this,
        psz_id,
        ull_metadata_version,
        ull_instance_id,
        ull_message_number,
        psz_session_id,
        p_types_list,
        p_scopes_list,
        p_xaddrs_list,
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
    )
}

unsafe extern "win64" fn pub_unpublish(
    this: *mut ComObj<DiscoveryPublisherInner>,
    psz_id: LPCWSTR,
    _ull_instance_id: ULONGLONG,
    _ull_message_number: ULONGLONG,
    psz_session_id: LPCWSTR,
    _p_any: *const WSDXML_ELEMENT,
) -> HRESULT {
    if this.is_null()
        || psz_id.is_null()
        || wcslen(psz_id) > WSD_MAX_TEXT_LENGTH
        || (!psz_session_id.is_null() && wcslen(psz_session_id) > WSD_MAX_TEXT_LENGTH)
    {
        return E_INVALIDARG;
    }
    let id = from_wide(psz_id);
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.started {
        return E_INVALIDARG;
    }
    st.published.remove(&id);
    S_OK
}

#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn pub_match_probe(
    this: *mut ComObj<DiscoveryPublisherInner>,
    p_probe_message: *const WSD_SOAP_MESSAGE,
    p_message_parameters: *mut c_void,
    psz_id: LPCWSTR,
    ull_metadata_version: ULONGLONG,
    ull_instance_id: ULONGLONG,
    ull_message_number: ULONGLONG,
    psz_session_id: LPCWSTR,
    p_types_list: *const WSD_NAME_LIST,
    p_scopes_list: *const WSD_URI_LIST,
    p_xaddrs_list: *const WSD_URI_LIST,
) -> HRESULT {
    pub_match_probe_ex(
        this,
        p_probe_message,
        p_message_parameters,
        psz_id,
        ull_metadata_version,
        ull_instance_id,
        ull_message_number,
        psz_session_id,
        p_types_list,
        p_scopes_list,
        p_xaddrs_list,
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
    )
}

#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn pub_match_resolve(
    this: *mut ComObj<DiscoveryPublisherInner>,
    p_resolve_message: *const WSD_SOAP_MESSAGE,
    p_message_parameters: *mut c_void,
    psz_id: LPCWSTR,
    ull_metadata_version: ULONGLONG,
    ull_instance_id: ULONGLONG,
    ull_message_number: ULONGLONG,
    psz_session_id: LPCWSTR,
    p_types_list: *const WSD_NAME_LIST,
    p_scopes_list: *const WSD_URI_LIST,
    p_xaddrs_list: *const WSD_URI_LIST,
) -> HRESULT {
    pub_match_resolve_ex(
        this,
        p_resolve_message,
        p_message_parameters,
        psz_id,
        ull_metadata_version,
        ull_instance_id,
        ull_message_number,
        psz_session_id,
        p_types_list,
        p_scopes_list,
        p_xaddrs_list,
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
    )
}

#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn pub_publish_ex(
    this: *mut ComObj<DiscoveryPublisherInner>,
    psz_id: LPCWSTR,
    ull_metadata_version: ULONGLONG,
    ull_instance_id: ULONGLONG,
    ull_message_number: ULONGLONG,
    psz_session_id: LPCWSTR,
    _p_types_list: *const WSD_NAME_LIST,
    _p_scopes_list: *const WSD_URI_LIST,
    _p_xaddrs_list: *const WSD_URI_LIST,
    _p_header_any: *const WSDXML_ELEMENT,
    _p_ref_param_any: *const WSDXML_ELEMENT,
    _p_policy_any: *const WSDXML_ELEMENT,
    _p_endpoint_ref_any: *const WSDXML_ELEMENT,
    _p_any: *const WSDXML_ELEMENT,
) -> HRESULT {
    if this.is_null()
        || psz_id.is_null()
        || wcslen(psz_id) > WSD_MAX_TEXT_LENGTH
        || (!psz_session_id.is_null() && wcslen(psz_session_id) > WSD_MAX_TEXT_LENGTH)
    {
        return E_INVALIDARG;
    }
    let id = from_wide(psz_id);
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.started {
        return E_INVALIDARG;
    }
    st.published.insert(
        id,
        PublishedRecord {
            _metadata_version: ull_metadata_version,
            _instance_id: ull_instance_id,
            _message_number: ull_message_number,
        },
    );
    S_OK
}

#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn pub_match_probe_ex(
    this: *mut ComObj<DiscoveryPublisherInner>,
    p_probe_message: *const WSD_SOAP_MESSAGE,
    _p_message_parameters: *mut c_void,
    psz_id: LPCWSTR,
    _ull_metadata_version: ULONGLONG,
    _ull_instance_id: ULONGLONG,
    _ull_message_number: ULONGLONG,
    psz_session_id: LPCWSTR,
    p_types_list: *const WSD_NAME_LIST,
    _p_scopes_list: *const WSD_URI_LIST,
    _p_xaddrs_list: *const WSD_URI_LIST,
    _p_header_any: *const WSDXML_ELEMENT,
    _p_ref_param_any: *const WSDXML_ELEMENT,
    _p_policy_any: *const WSDXML_ELEMENT,
    _p_endpoint_ref_any: *const WSDXML_ELEMENT,
    _p_any: *const WSDXML_ELEMENT,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let started = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).started;
    if !started {
        return E_ABORT;
    }
    if psz_id.is_null()
        || wcslen(psz_id) > WSD_MAX_TEXT_LENGTH
        || (!psz_session_id.is_null() && wcslen(psz_session_id) > WSD_MAX_TEXT_LENGTH)
        || p_probe_message.is_null()
    {
        return E_INVALIDARG;
    }
    let msg = std::ptr::read_unaligned(p_probe_message);
    if msg.Body.is_null() {
        return E_INVALIDARG;
    }
    let probe = std::ptr::read_unaligned(msg.Body as *const WSD_PROBE);
    let mut cur = probe.Types;
    while !cur.is_null() {
        let node = std::ptr::read_unaligned(cur);
        if !is_name_in_list(node.Element, p_types_list) {
            return S_OK;
        }
        cur = node.Next;
    }
    S_OK
}

#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn pub_match_resolve_ex(
    this: *mut ComObj<DiscoveryPublisherInner>,
    p_resolve_message: *const WSD_SOAP_MESSAGE,
    _p_message_parameters: *mut c_void,
    psz_id: LPCWSTR,
    _ull_metadata_version: ULONGLONG,
    _ull_instance_id: ULONGLONG,
    _ull_message_number: ULONGLONG,
    psz_session_id: LPCWSTR,
    _p_types_list: *const WSD_NAME_LIST,
    _p_scopes_list: *const WSD_URI_LIST,
    _p_xaddrs_list: *const WSD_URI_LIST,
    _p_header_any: *const WSDXML_ELEMENT,
    _p_ref_param_any: *const WSDXML_ELEMENT,
    _p_policy_any: *const WSDXML_ELEMENT,
    _p_endpoint_ref_any: *const WSDXML_ELEMENT,
    _p_any: *const WSDXML_ELEMENT,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let started = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).started;
    if !started {
        return E_ABORT;
    }
    if psz_id.is_null()
        || wcslen(psz_id) > WSD_MAX_TEXT_LENGTH
        || (!psz_session_id.is_null() && wcslen(psz_session_id) > WSD_MAX_TEXT_LENGTH)
        || p_resolve_message.is_null()
    {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn pub_register_scope_rule(
    this: *mut ComObj<DiscoveryPublisherInner>,
    p_rule: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(p_rule).map(Arc::new) else {
        return E_INVALIDARG;
    };
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.scope_rules.push(retained);
    S_OK
}

unsafe extern "win64" fn pub_unregister_scope_rule(
    this: *mut ComObj<DiscoveryPublisherInner>,
    p_rule: *mut c_void,
) -> HRESULT {
    if this.is_null() || p_rule.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = st.scope_rules.iter().position(|r| r.as_ptr() == p_rule) {
            Some(st.scope_rules.remove(pos))
        } else {
            None
        }
    };
    if removed.is_some() {
        drop(removed);
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn pub_get_xml_context(
    this: *mut ComObj<DiscoveryPublisherInner>,
    pp_context: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || pp_context.is_null() {
        return E_INVALIDARG;
    }
    let guard = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.xml_context.clone()
    };
    if let Some(guard) = guard {
        let ptr = guard.as_ptr();
        com_call_add_ref(ptr);
        drop(guard);
        std::ptr::write_unaligned(pp_context, ptr);
    } else {
        write_null_out(pp_context);
    }
    S_OK
}

fn publisher_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pub_qi as *const () as usize,
            com_add_ref::<DiscoveryPublisherInner> as *const () as usize,
            com_release::<DiscoveryPublisherInner> as *const () as usize,
            pub_set_address_family as *const () as usize,
            pub_register_sink as *const () as usize,
            pub_unregister_sink as *const () as usize,
            pub_publish as *const () as usize,
            pub_unpublish as *const () as usize,
            pub_match_probe as *const () as usize,
            pub_match_resolve as *const () as usize,
            pub_publish_ex as *const () as usize,
            pub_match_probe_ex as *const () as usize,
            pub_match_resolve_ex as *const () as usize,
            pub_register_scope_rule as *const () as usize,
            pub_unregister_scope_rule as *const () as usize,
            pub_get_xml_context as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn WSDCreateDiscoveryPublisher(
    p_context: *mut c_void,
    pp_publisher: *mut *mut c_void,
) -> HRESULT {
    if pp_publisher.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_publisher);
    let ctx = if p_context.is_null() {
        let mut created: *mut c_void = std::ptr::null_mut();
        let hr = WSDXMLCreateContext(&mut created);
        if hr < 0 {
            return hr;
        }
        ComPtr::from_raw(created).map(Arc::new)
    } else {
        ComPtr::retain(p_context).map(Arc::new)
    };
    if let Some(ref c) = ctx {
        register_default_wsd_namespaces(c.as_ptr());
    }
    let obj = ComObj::new(
        publisher_vtbl(),
        DiscoveryPublisherInner {
            state: Mutex::new(DiscoveryPublisherState {
                xml_context: ctx,
                address_family: 0,
                started: false,
                sinks: Vec::new(),
                scope_rules: Vec::new(),
                published: HashMap::new(),
            }),
        },
    );
    std::ptr::write_unaligned(pp_publisher, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn WSDCreateDiscoveryPublisher2(
    p_context: *mut c_void,
    p_config_params: *const WSD_CONFIG_PARAM,
    dw_config_param_count: DWORD,
    pp_publisher: *mut *mut c_void,
) -> HRESULT {
    if dw_config_param_count > 0 && p_config_params.is_null() {
        return E_INVALIDARG;
    }
    WSDCreateDiscoveryPublisher(p_context, pp_publisher)
}

// --- IWSDiscoveryProvider COM object ---

struct DiscoveryProviderState {
    xml_context: Option<Arc<ComPtr>>,
    address_family: DWORD,
    sink: Option<Arc<ComPtr>>,
}

struct DiscoveryProviderInner {
    state: Mutex<DiscoveryProviderState>,
}

impl Drop for DiscoveryProviderInner {
    fn drop(&mut self) {
        let (ctx, sink) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.xml_context.take(), st.sink.take())
        };
        drop(sink);
        drop(ctx);
    }
}

unsafe extern "win64" fn prov_qi(
    this: *mut ComObj<DiscoveryProviderInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWSDiscoveryProvider])
}

unsafe extern "win64" fn prov_set_address_family(
    this: *mut ComObj<DiscoveryProviderInner>,
    address_family: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.address_family != 0 {
        return STG_E_INVALIDFUNCTION;
    }
    if address_family == WSDAPI_ADDRESSFAMILY_IPV4
        || address_family == WSDAPI_ADDRESSFAMILY_IPV6
        || address_family == (WSDAPI_ADDRESSFAMILY_IPV4 | WSDAPI_ADDRESSFAMILY_IPV6)
    {
        st.address_family = address_family;
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn prov_attach(
    this: *mut ComObj<DiscoveryProviderInner>,
    p_sink: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(p_sink).map(Arc::new) else {
        return E_INVALIDARG;
    };
    let old = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.sink.replace(retained)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn prov_detach(this: *mut ComObj<DiscoveryProviderInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let old = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.sink.take()
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn prov_search_by_id(
    this: *mut ComObj<DiscoveryProviderInner>,
    psz_id: LPCWSTR,
    psz_tag: LPCWSTR,
) -> HRESULT {
    if this.is_null()
        || psz_id.is_null()
        || wcslen(psz_id) > WSD_MAX_TEXT_LENGTH
        || (!psz_tag.is_null() && wcslen(psz_tag) > WSD_MAX_TEXT_LENGTH)
    {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn prov_search_by_address(
    this: *mut ComObj<DiscoveryProviderInner>,
    psz_address: LPCWSTR,
    psz_tag: LPCWSTR,
) -> HRESULT {
    if this.is_null()
        || psz_address.is_null()
        || wcslen(psz_address) > WSD_MAX_TEXT_LENGTH
        || (!psz_tag.is_null() && wcslen(psz_tag) > WSD_MAX_TEXT_LENGTH)
    {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn prov_search_by_type(
    this: *mut ComObj<DiscoveryProviderInner>,
    _p_types_list: *const WSD_NAME_LIST,
    _p_scopes_list: *const WSD_URI_LIST,
    psz_match_by: LPCWSTR,
    psz_tag: LPCWSTR,
) -> HRESULT {
    if this.is_null()
        || (!psz_match_by.is_null() && wcslen(psz_match_by) > WSD_MAX_TEXT_LENGTH)
        || (!psz_tag.is_null() && wcslen(psz_tag) > WSD_MAX_TEXT_LENGTH)
    {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn prov_get_xml_context(
    this: *mut ComObj<DiscoveryProviderInner>,
    pp_context: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || pp_context.is_null() {
        return E_INVALIDARG;
    }
    let guard = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.xml_context.clone()
    };
    if let Some(guard) = guard {
        let ptr = guard.as_ptr();
        com_call_add_ref(ptr);
        drop(guard);
        std::ptr::write_unaligned(pp_context, ptr);
    } else {
        write_null_out(pp_context);
    }
    S_OK
}

fn provider_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            prov_qi as *const () as usize,
            com_add_ref::<DiscoveryProviderInner> as *const () as usize,
            com_release::<DiscoveryProviderInner> as *const () as usize,
            prov_set_address_family as *const () as usize,
            prov_attach as *const () as usize,
            prov_detach as *const () as usize,
            prov_search_by_id as *const () as usize,
            prov_search_by_address as *const () as usize,
            prov_search_by_type as *const () as usize,
            prov_get_xml_context as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn WSDCreateDiscoveryProvider(
    p_context: *mut c_void,
    pp_provider: *mut *mut c_void,
) -> HRESULT {
    if pp_provider.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_provider);
    let ctx = if p_context.is_null() {
        let mut created: *mut c_void = std::ptr::null_mut();
        let hr = WSDXMLCreateContext(&mut created);
        if hr < 0 {
            return hr;
        }
        ComPtr::from_raw(created).map(Arc::new)
    } else {
        ComPtr::retain(p_context).map(Arc::new)
    };
    if let Some(ref c) = ctx {
        register_default_wsd_namespaces(c.as_ptr());
    }
    let obj = ComObj::new(
        provider_vtbl(),
        DiscoveryProviderInner {
            state: Mutex::new(DiscoveryProviderState {
                xml_context: ctx,
                address_family: 0,
                sink: None,
            }),
        },
    );
    std::ptr::write_unaligned(pp_provider, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn WSDCreateDiscoveryProvider2(
    p_context: *mut c_void,
    p_config_params: *const WSD_CONFIG_PARAM,
    dw_config_param_count: DWORD,
    pp_provider: *mut *mut c_void,
) -> HRESULT {
    if dw_config_param_count > 0 && p_config_params.is_null() {
        return E_INVALIDARG;
    }
    WSDCreateDiscoveryProvider(p_context, pp_provider)
}

// ---------------------------------------------------------------------------
// 6. Device Proxy & Device Host COM objects
// ---------------------------------------------------------------------------

struct DeviceProxyState {
    device_id: String,
    local_id: String,
    xml_context: Option<Arc<ComPtr>>,
}

struct DeviceProxyInner {
    state: Mutex<DeviceProxyState>,
}

impl Drop for DeviceProxyInner {
    fn drop(&mut self) {
        let ctx = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .xml_context
            .take();
        drop(ctx);
    }
}

unsafe extern "win64" fn dproxy_qi(
    this: *mut ComObj<DeviceProxyInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWSDDeviceProxy])
}

unsafe extern "win64" fn dproxy_init(
    this: *mut ComObj<DeviceProxyInner>,
    psz_device_id: LPCWSTR,
    _p_device_address: *mut c_void,
    psz_local_id: LPCWSTR,
    p_context: *mut c_void,
    _p_sponsor: *mut c_void,
) -> HRESULT {
    if this.is_null() || psz_device_id.is_null() || psz_local_id.is_null() {
        return E_INVALIDARG;
    }
    let retained_ctx = ComPtr::retain(p_context).map(Arc::new);
    let old_ctx = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.device_id = from_wide(psz_device_id);
        st.local_id = from_wide(psz_local_id);
        if let Some(new_ctx) = retained_ctx {
            st.xml_context.replace(new_ctx)
        } else {
            None
        }
    };
    drop(old_ctx);
    S_OK
}

unsafe extern "win64" fn dproxy_begin_get_metadata(
    _this: *mut ComObj<DeviceProxyInner>,
    pp_result: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_result);
    E_NOTIMPL
}

unsafe extern "win64" fn dproxy_end_get_metadata(
    _this: *mut ComObj<DeviceProxyInner>,
    _p_result: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn dproxy_get_host_metadata(
    _this: *mut ComObj<DeviceProxyInner>,
    pp_host_metadata: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_host_metadata);
    E_NOTIMPL
}

unsafe extern "win64" fn dproxy_get_this_model_metadata(
    _this: *mut ComObj<DeviceProxyInner>,
    pp_model_metadata: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_model_metadata);
    E_NOTIMPL
}

unsafe extern "win64" fn dproxy_get_this_device_metadata(
    _this: *mut ComObj<DeviceProxyInner>,
    pp_device_metadata: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_device_metadata);
    E_NOTIMPL
}

unsafe extern "win64" fn dproxy_get_all_metadata(
    _this: *mut ComObj<DeviceProxyInner>,
    pp_metadata: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_metadata);
    E_NOTIMPL
}

unsafe extern "win64" fn dproxy_get_service_proxy_by_id(
    _this: *mut ComObj<DeviceProxyInner>,
    _psz_service_id: LPCWSTR,
    pp_service_proxy: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_service_proxy);
    E_NOTIMPL
}

unsafe extern "win64" fn dproxy_get_service_proxy_by_type(
    _this: *mut ComObj<DeviceProxyInner>,
    _p_type: *const WSDXML_NAME,
    pp_service_proxy: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_service_proxy);
    E_NOTIMPL
}

unsafe extern "win64" fn dproxy_get_endpoint_proxy(
    _this: *mut ComObj<DeviceProxyInner>,
    pp_proxy: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_proxy);
    E_NOTIMPL
}

fn device_proxy_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dproxy_qi as *const () as usize,
            com_add_ref::<DeviceProxyInner> as *const () as usize,
            com_release::<DeviceProxyInner> as *const () as usize,
            dproxy_init as *const () as usize,
            dproxy_begin_get_metadata as *const () as usize,
            dproxy_end_get_metadata as *const () as usize,
            dproxy_get_host_metadata as *const () as usize,
            dproxy_get_this_model_metadata as *const () as usize,
            dproxy_get_this_device_metadata as *const () as usize,
            dproxy_get_all_metadata as *const () as usize,
            dproxy_get_service_proxy_by_id as *const () as usize,
            dproxy_get_service_proxy_by_type as *const () as usize,
            dproxy_get_endpoint_proxy as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn WSDCreateDeviceProxy(
    psz_device_id: LPCWSTR,
    psz_local_id: LPCWSTR,
    p_context: *mut c_void,
    pp_device_proxy: *mut *mut c_void,
) -> HRESULT {
    if pp_device_proxy.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_device_proxy);
    if psz_device_id.is_null() || psz_local_id.is_null() {
        return E_INVALIDARG;
    }
    let dev_id = from_wide(psz_device_id);
    let loc_id = from_wide(psz_local_id);
    if dev_id.is_empty() || loc_id.is_empty() {
        return E_INVALIDARG;
    }
    let ctx = if p_context.is_null() {
        let mut created: *mut c_void = std::ptr::null_mut();
        let hr = WSDXMLCreateContext(&mut created);
        if hr < 0 {
            return hr;
        }
        ComPtr::from_raw(created).map(Arc::new)
    } else {
        ComPtr::retain(p_context).map(Arc::new)
    };
    let obj = ComObj::new(
        device_proxy_vtbl(),
        DeviceProxyInner {
            state: Mutex::new(DeviceProxyState {
                device_id: dev_id,
                local_id: loc_id,
                xml_context: ctx,
            }),
        },
    );
    std::ptr::write_unaligned(pp_device_proxy, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn WSDCreateDeviceProxy2(
    psz_device_id: LPCWSTR,
    psz_local_id: LPCWSTR,
    p_context: *mut c_void,
    p_config_params: *const WSD_CONFIG_PARAM,
    dw_config_param_count: DWORD,
    pp_device_proxy: *mut *mut c_void,
) -> HRESULT {
    if dw_config_param_count > 0 && p_config_params.is_null() {
        return E_INVALIDARG;
    }
    WSDCreateDeviceProxy(psz_device_id, psz_local_id, p_context, pp_device_proxy)
}

pub unsafe extern "win64" fn WSDCreateDeviceProxyAdvanced(
    psz_device_id: LPCWSTR,
    _p_device_address: *mut c_void,
    psz_local_id: LPCWSTR,
    p_context: *mut c_void,
    pp_device_proxy: *mut *mut c_void,
) -> HRESULT {
    WSDCreateDeviceProxy(psz_device_id, psz_local_id, p_context, pp_device_proxy)
}

// --- IWSDDeviceHost COM object ---

struct DeviceHostState {
    local_id: String,
    xml_context: Option<Arc<ComPtr>>,
    host_addresses: Vec<Arc<ComPtr>>,
    started: bool,
    services: HashMap<String, Arc<ComPtr>>,
}

struct DeviceHostInner {
    state: Mutex<DeviceHostState>,
}

impl Drop for DeviceHostInner {
    fn drop(&mut self) {
        let (ctx, addrs, svcs) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                st.xml_context.take(),
                std::mem::take(&mut st.host_addresses),
                std::mem::take(&mut st.services),
            )
        };
        drop(svcs);
        drop(addrs);
        drop(ctx);
    }
}

unsafe extern "win64" fn dhost_qi(
    this: *mut ComObj<DeviceHostInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWSDDeviceHost])
}

/// `IWSDDeviceHost::Init(LPCWSTR pszLocalId, IWSDXMLContext *pContext, IWSDAddress **ppHostAddresses, DWORD dwHostAddressCount)` (wsdhost.idl).
unsafe extern "win64" fn dhost_init(
    this: *mut ComObj<DeviceHostInner>,
    psz_local_id: LPCWSTR,
    p_context: *mut c_void,
    pp_host_addresses: *const *mut c_void,
    dw_host_address_count: DWORD,
) -> HRESULT {
    if this.is_null() || psz_local_id.is_null() {
        return E_INVALIDARG;
    }
    let loc_id = from_wide(psz_local_id);
    if loc_id.is_empty() {
        return E_INVALIDARG;
    }
    if dw_host_address_count > 0 && pp_host_addresses.is_null() {
        return E_INVALIDARG;
    }
    if dw_host_address_count > 1024 {
        return E_INVALIDARG;
    }
    let mut new_addrs = Vec::with_capacity(dw_host_address_count as usize);
    for i in 0..dw_host_address_count as usize {
        let addr_ptr = std::ptr::read_unaligned(pp_host_addresses.add(i));
        let Some(retained) = ComPtr::retain(addr_ptr).map(Arc::new) else {
            drop(new_addrs);
            return E_INVALIDARG;
        };
        new_addrs.push(retained);
    }
    let retained_ctx = ComPtr::retain(p_context).map(Arc::new);
    let (old_ctx, old_addrs) = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.local_id = loc_id;
        let prev_addrs = std::mem::replace(&mut st.host_addresses, new_addrs);
        let prev_ctx = if let Some(new_ctx) = retained_ctx {
            st.xml_context.replace(new_ctx)
        } else {
            None
        };
        (prev_ctx, prev_addrs)
    };
    drop(old_addrs);
    drop(old_ctx);
    S_OK
}

unsafe extern "win64" fn dhost_start(
    this: *mut ComObj<DeviceHostInner>,
    _ull_instance_id: ULONGLONG,
    _p_scope_list: *const WSD_URI_LIST,
    _p_notification_sink: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).started = true;
    S_OK
}

unsafe extern "win64" fn dhost_stop(this: *mut ComObj<DeviceHostInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).started = false;
    S_OK
}

unsafe extern "win64" fn dhost_terminate(this: *mut ComObj<DeviceHostInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let svcs = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.started = false;
        std::mem::take(&mut st.services)
    };
    drop(svcs);
    S_OK
}

unsafe extern "win64" fn dhost_register_port_type(
    this: *mut ComObj<DeviceHostInner>,
    p_port_type: *const c_void,
) -> HRESULT {
    if this.is_null() || p_port_type.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn dhost_set_metadata(
    this: *mut ComObj<DeviceHostInner>,
    p_this_model_metadata: *const c_void,
    p_this_device_metadata: *const c_void,
    _p_host_metadata: *const c_void,
    _p_custom_metadata: *const c_void,
) -> HRESULT {
    if this.is_null() || p_this_model_metadata.is_null() || p_this_device_metadata.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn dhost_register_service(
    this: *mut ComObj<DeviceHostInner>,
    psz_service_id: LPCWSTR,
    p_service: *mut c_void,
) -> HRESULT {
    if this.is_null() || psz_service_id.is_null() {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(p_service).map(Arc::new) else {
        return E_INVALIDARG;
    };
    let id = from_wide(psz_service_id);
    let old = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.services.insert(id, retained)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn dhost_retire_service(
    this: *mut ComObj<DeviceHostInner>,
    psz_service_id: LPCWSTR,
) -> HRESULT {
    if this.is_null() || psz_service_id.is_null() {
        return E_INVALIDARG;
    }
    let id = from_wide(psz_service_id);
    let old = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.services.remove(&id)
    };
    if old.is_some() {
        drop(old);
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn dhost_add_dynamic_service(
    this: *mut ComObj<DeviceHostInner>,
    psz_service_id: LPCWSTR,
    _psz_endpoint_address: LPCWSTR,
    _p_port_type: *const c_void,
    _p_port_name: *const WSDXML_NAME,
    _p_any: *const WSDXML_ELEMENT,
    p_service: *mut c_void,
) -> HRESULT {
    if this.is_null() || psz_service_id.is_null() {
        return E_INVALIDARG;
    }
    if !p_service.is_null() {
        return dhost_register_service(this, psz_service_id, p_service);
    }
    S_OK
}

unsafe extern "win64" fn dhost_remove_dynamic_service(
    this: *mut ComObj<DeviceHostInner>,
    psz_service_id: LPCWSTR,
) -> HRESULT {
    dhost_retire_service(this, psz_service_id)
}

unsafe extern "win64" fn dhost_set_service_discoverable(
    this: *mut ComObj<DeviceHostInner>,
    psz_service_id: LPCWSTR,
    _f_discoverable: BOOL,
) -> HRESULT {
    if this.is_null() || psz_service_id.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn dhost_signal_event(
    this: *mut ComObj<DeviceHostInner>,
    psz_service_id: LPCWSTR,
    _p_body: *const c_void,
    _p_operation: *const c_void,
) -> HRESULT {
    if this.is_null() || psz_service_id.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

fn device_host_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dhost_qi as *const () as usize,
            com_add_ref::<DeviceHostInner> as *const () as usize,
            com_release::<DeviceHostInner> as *const () as usize,
            dhost_init as *const () as usize,
            dhost_start as *const () as usize,
            dhost_stop as *const () as usize,
            dhost_terminate as *const () as usize,
            dhost_register_port_type as *const () as usize,
            dhost_set_metadata as *const () as usize,
            dhost_register_service as *const () as usize,
            dhost_retire_service as *const () as usize,
            dhost_add_dynamic_service as *const () as usize,
            dhost_remove_dynamic_service as *const () as usize,
            dhost_set_service_discoverable as *const () as usize,
            dhost_signal_event as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn WSDCreateDeviceHost(
    psz_local_id: LPCWSTR,
    p_context: *mut c_void,
    pp_device_host: *mut *mut c_void,
) -> HRESULT {
    if pp_device_host.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_device_host);
    if psz_local_id.is_null() {
        return E_INVALIDARG;
    }
    let loc_id = from_wide(psz_local_id);
    if loc_id.is_empty() {
        return E_INVALIDARG;
    }
    let ctx = if p_context.is_null() {
        let mut created: *mut c_void = std::ptr::null_mut();
        let hr = WSDXMLCreateContext(&mut created);
        if hr < 0 {
            return hr;
        }
        ComPtr::from_raw(created).map(Arc::new)
    } else {
        ComPtr::retain(p_context).map(Arc::new)
    };
    let obj = ComObj::new(
        device_host_vtbl(),
        DeviceHostInner {
            state: Mutex::new(DeviceHostState {
                local_id: loc_id,
                xml_context: ctx,
                host_addresses: Vec::new(),
                started: false,
                services: HashMap::new(),
            }),
        },
    );
    std::ptr::write_unaligned(pp_device_host, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn WSDCreateDeviceHost2(
    psz_local_id: LPCWSTR,
    p_context: *mut c_void,
    p_config_params: *const WSD_CONFIG_PARAM,
    dw_config_param_count: DWORD,
    pp_device_host: *mut *mut c_void,
) -> HRESULT {
    if dw_config_param_count > 0 && p_config_params.is_null() {
        return E_INVALIDARG;
    }
    WSDCreateDeviceHost(psz_local_id, p_context, pp_device_host)
}

pub unsafe extern "win64" fn WSDCreateDeviceHostAdvanced(
    psz_local_id: LPCWSTR,
    p_context: *mut c_void,
    pp_host_addresses: *const *mut c_void,
    dw_host_address_count: DWORD,
    pp_device_host: *mut *mut c_void,
) -> HRESULT {
    if pp_device_host.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_device_host);
    if (dw_host_address_count > 0 && pp_host_addresses.is_null()) || dw_host_address_count > 1024 {
        return E_INVALIDARG;
    }
    let mut host: *mut c_void = std::ptr::null_mut();
    let hr = WSDCreateDeviceHost(psz_local_id, p_context, &mut host);
    if hr < 0 {
        return hr;
    }
    if dw_host_address_count > 0 {
        let init_hr = dhost_init(
            host as *mut ComObj<DeviceHostInner>,
            psz_local_id,
            p_context,
            pp_host_addresses,
            dw_host_address_count,
        );
        if init_hr < 0 {
            ComObj::release(host as *mut ComObj<DeviceHostInner>);
            return init_hr;
        }
    }
    std::ptr::write_unaligned(pp_device_host, host);
    S_OK
}

// ---------------------------------------------------------------------------
// 7. SOAP Fault Generation & Processing
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WSDGenerateFaultEx(
    p_code: *mut WSDXML_NAME,
    p_sub_code: *mut WSDXML_NAME,
    p_reasons: *mut WSD_LOCALIZED_STRING_LIST,
    psz_detail: LPCWSTR,
    pp_fault: *mut *mut WSD_SOAP_FAULT,
) -> HRESULT {
    if pp_fault.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_fault);
    if p_code.is_null() || p_reasons.is_null() {
        return E_INVALIDARG;
    }

    let fault = WSDAllocateLinkedMemory(std::ptr::null_mut(), std::mem::size_of::<WSD_SOAP_FAULT>())
        as *mut WSD_SOAP_FAULT;
    if fault.is_null() {
        return E_OUTOFMEMORY;
    }

    // Build Fault Code (+ optional Subcode)
    let code_struct =
        WSDAllocateLinkedMemory(fault as *mut c_void, std::mem::size_of::<WSD_SOAP_FAULT_CODE>())
            as *mut WSD_SOAP_FAULT_CODE;
    if code_struct.is_null() {
        WSDFreeLinkedMemory(fault as *mut c_void);
        return E_OUTOFMEMORY;
    }
    let code_name = dup_name_raw_linked(code_struct as *mut c_void, p_code);
    if code_name.is_null() {
        WSDFreeLinkedMemory(fault as *mut c_void);
        return E_OUTOFMEMORY;
    }
    let subcode_ptr = if !p_sub_code.is_null() {
        let sc = WSDAllocateLinkedMemory(
            code_struct as *mut c_void,
            std::mem::size_of::<WSD_SOAP_FAULT_SUBCODE>(),
        ) as *mut WSD_SOAP_FAULT_SUBCODE;
        if sc.is_null() {
            WSDFreeLinkedMemory(fault as *mut c_void);
            return E_OUTOFMEMORY;
        }
        let sc_name = dup_name_raw_linked(sc as *mut c_void, p_sub_code);
        if sc_name.is_null() {
            WSDFreeLinkedMemory(fault as *mut c_void);
            return E_OUTOFMEMORY;
        }
        std::ptr::write_unaligned(
            sc,
            WSD_SOAP_FAULT_SUBCODE {
                Value: sc_name,
                Subcode: std::ptr::null_mut(),
            },
        );
        sc
    } else {
        std::ptr::null_mut()
    };
    std::ptr::write_unaligned(
        code_struct,
        WSD_SOAP_FAULT_CODE {
            Value: code_name,
            Subcode: subcode_ptr,
        },
    );

    // Build Fault Reason list
    let reason_struct =
        WSDAllocateLinkedMemory(fault as *mut c_void, std::mem::size_of::<WSD_SOAP_FAULT_REASON>())
            as *mut WSD_SOAP_FAULT_REASON;
    if reason_struct.is_null() {
        WSDFreeLinkedMemory(fault as *mut c_void);
        return E_OUTOFMEMORY;
    }
    let mut head: *mut WSD_LOCALIZED_STRING_LIST = std::ptr::null_mut();
    let mut tail: *mut WSD_LOCALIZED_STRING_LIST = std::ptr::null_mut();
    let mut src_cur = p_reasons as *const WSD_LOCALIZED_STRING_LIST;
    while !src_cur.is_null() {
        let src_node = std::ptr::read_unaligned(src_cur);
        if !src_node.Element.is_null() {
            let src_el = std::ptr::read_unaligned(src_node.Element);
            let dst_node = WSDAllocateLinkedMemory(
                reason_struct as *mut c_void,
                std::mem::size_of::<WSD_LOCALIZED_STRING_LIST>(),
            ) as *mut WSD_LOCALIZED_STRING_LIST;
            let dst_el = WSDAllocateLinkedMemory(
                reason_struct as *mut c_void,
                std::mem::size_of::<WSD_LOCALIZED_STRING>(),
            ) as *mut WSD_LOCALIZED_STRING;
            if dst_node.is_null() || dst_el.is_null() {
                WSDFreeLinkedMemory(fault as *mut c_void);
                return E_OUTOFMEMORY;
            }
            let lang_p = if src_el.lang.is_null() {
                dup_wide_linked(dst_el as *mut c_void, "en-US")
            } else {
                dup_wide_ptr_linked(dst_el as *mut c_void, src_el.lang)
            };
            let str_p = if src_el.String.is_null() {
                dup_wide_linked(dst_el as *mut c_void, "")
            } else {
                dup_wide_ptr_linked(dst_el as *mut c_void, src_el.String)
            };
            std::ptr::write_unaligned(
                dst_el,
                WSD_LOCALIZED_STRING {
                    lang: lang_p,
                    String: str_p,
                },
            );
            std::ptr::write_unaligned(
                dst_node,
                WSD_LOCALIZED_STRING_LIST {
                    Next: std::ptr::null_mut(),
                    Element: dst_el,
                },
            );
            if head.is_null() {
                head = dst_node;
            } else {
                let mut prev = std::ptr::read_unaligned(tail);
                prev.Next = dst_node;
                std::ptr::write_unaligned(tail, prev);
            }
            tail = dst_node;
        }
        src_cur = src_node.Next;
    }
    std::ptr::write_unaligned(reason_struct, WSD_SOAP_FAULT_REASON { Text: head });

    // Optional Detail XML element
    let detail_elem = if !psz_detail.is_null() {
        let mut detail_name: *mut WSDXML_NAME = std::ptr::null_mut();
        let detail_w = to_wide_z("Detail");
        let soap_w = to_wide_z(SOAP_ENVELOPE_NS);
        let hr = WSDXMLGetNameFromBuiltinNamespace(soap_w.as_ptr(), detail_w.as_ptr(), &mut detail_name);
        if hr < 0 {
            WSDFreeLinkedMemory(fault as *mut c_void);
            return hr;
        }
        let mut elem: *mut WSDXML_ELEMENT = std::ptr::null_mut();
        let hr2 = WSDXMLBuildAnyForSingleElement(detail_name, psz_detail, &mut elem);
        WSDFreeLinkedMemory(detail_name as *mut c_void);
        if hr2 < 0 {
            WSDFreeLinkedMemory(fault as *mut c_void);
            return hr2;
        }
        WSDAttachLinkedMemory(fault as *mut c_void, elem as *mut c_void);
        elem
    } else {
        std::ptr::null_mut()
    };

    std::ptr::write_unaligned(
        fault,
        WSD_SOAP_FAULT {
            Code: code_struct,
            Reason: reason_struct,
            Node: std::ptr::null(),
            Role: std::ptr::null(),
            Detail: detail_elem,
        },
    );
    std::ptr::write_unaligned(pp_fault, fault);
    S_OK
}

pub unsafe extern "win64" fn WSDGenerateFault(
    psz_code: LPCWSTR,
    psz_sub_code: LPCWSTR,
    psz_reason: LPCWSTR,
    psz_detail: LPCWSTR,
    p_context: *mut c_void,
    pp_fault: *mut *mut WSD_SOAP_FAULT,
) -> HRESULT {
    if pp_fault.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_fault);
    if psz_code.is_null() || psz_reason.is_null() || p_context.is_null() {
        return E_INVALIDARG;
    }

    let soap_ns_w = to_wide_z(SOAP_ENVELOPE_NS);
    let mut code_name: *mut WSDXML_NAME = std::ptr::null_mut();
    let hr = crate::com::com_call_slot(
        p_context,
        4, // IWSDXMLContext::AddNameToNamespace
        soap_ns_w.as_ptr() as u64,
        psz_code as u64,
        (&mut code_name as *mut *mut WSDXML_NAME) as u64,
    );
    if hr < 0 || code_name.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }

    let mut subcode_name: *mut WSDXML_NAME = std::ptr::null_mut();
    if !psz_sub_code.is_null() {
        let hr2 = crate::com::com_call_slot(
            p_context,
            4,
            soap_ns_w.as_ptr() as u64,
            psz_sub_code as u64,
            (&mut subcode_name as *mut *mut WSDXML_NAME) as u64,
        );
        if hr2 < 0 {
            WSDFreeLinkedMemory(code_name as *mut c_void);
            return hr2;
        }
    }

    let lang_w = to_wide_z("en-US");
    let mut loc = WSD_LOCALIZED_STRING {
        lang: lang_w.as_ptr(),
        String: psz_reason,
    };
    let mut list = WSD_LOCALIZED_STRING_LIST {
        Next: std::ptr::null_mut(),
        Element: &mut loc,
    };

    let res = WSDGenerateFaultEx(code_name, subcode_name, &mut list, psz_detail, pp_fault);
    WSDFreeLinkedMemory(code_name as *mut c_void);
    if !subcode_name.is_null() {
        WSDFreeLinkedMemory(subcode_name as *mut c_void);
    }
    res
}

pub unsafe extern "win64" fn WSDProcessFault(
    p_fault: *const WSD_SOAP_FAULT,
    p_hr: *mut HRESULT,
) -> HRESULT {
    if p_fault.is_null() {
        return E_INVALIDARG;
    }
    if !p_hr.is_null() {
        std::ptr::write_unaligned(p_hr, E_FAIL);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// 8. URI Encoding/Decoding, Configuration Options & Remaining Utilities
// ---------------------------------------------------------------------------

struct WsdConfig {
    max_inbound_message_size: DWORD,
    trace_xml_to_debugger: BOOL,
    trace_xml_to_file: String,
}

fn wsd_config() -> &'static Mutex<WsdConfig> {
    static CFG: OnceLock<Mutex<WsdConfig>> = OnceLock::new();
    CFG.get_or_init(|| {
        Mutex::new(WsdConfig {
            max_inbound_message_size: 32_768,
            trace_xml_to_debugger: FALSE,
            trace_xml_to_file: String::new(),
        })
    })
}

pub unsafe extern "win64" fn WSDGetConfigurationOption(
    dw_option: DWORD,
    p_void: *mut c_void,
    cb_in_buffer: DWORD,
) -> HRESULT {
    if p_void.is_null() {
        return E_INVALIDARG;
    }
    let cfg = wsd_config().lock().unwrap_or_else(|e| e.into_inner());
    match dw_option {
        WSDAPI_OPTION_MAX_INBOUND_MESSAGE_SIZE => {
            if cb_in_buffer < 4 {
                return E_INVALIDARG;
            }
            std::ptr::write_unaligned(p_void as *mut DWORD, cfg.max_inbound_message_size);
            S_OK
        }
        WSDAPI_OPTION_TRACE_XML_TO_DEBUGGER => {
            if cb_in_buffer < 4 {
                return E_INVALIDARG;
            }
            std::ptr::write_unaligned(p_void as *mut BOOL, cfg.trace_xml_to_debugger);
            S_OK
        }
        WSDAPI_OPTION_TRACE_XML_TO_FILE => {
            let wide = to_wide_z(&cfg.trace_xml_to_file);
            let need = (wide.len() * 2) as DWORD;
            if cb_in_buffer < need {
                return 0x8007_007Au32 as HRESULT;
            }
            std::ptr::copy_nonoverlapping(
                wide.as_ptr() as *const u8,
                p_void as *mut u8,
                wide.len() * 2,
            );
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn WSDSetConfigurationOption(
    dw_option: DWORD,
    p_void: *const c_void,
    cb_in_buffer: DWORD,
) -> HRESULT {
    if p_void.is_null() {
        return E_INVALIDARG;
    }
    let mut cfg = wsd_config().lock().unwrap_or_else(|e| e.into_inner());
    match dw_option {
        WSDAPI_OPTION_MAX_INBOUND_MESSAGE_SIZE => {
            if cb_in_buffer < 4 {
                return E_INVALIDARG;
            }
            let val = std::ptr::read_unaligned(p_void as *const DWORD);
            if val < 32_768 || val > 1_048_576 {
                return E_INVALIDARG;
            }
            cfg.max_inbound_message_size = val;
            S_OK
        }
        WSDAPI_OPTION_TRACE_XML_TO_DEBUGGER => {
            if cb_in_buffer < 4 {
                return E_INVALIDARG;
            }
            cfg.trace_xml_to_debugger = std::ptr::read_unaligned(p_void as *const BOOL);
            S_OK
        }
        WSDAPI_OPTION_TRACE_XML_TO_FILE => {
            if cb_in_buffer < 2 || (cb_in_buffer as usize) > (WSD_MAX_TEXT_LENGTH + 1) * 2 {
                return E_INVALIDARG;
            }
            let max_units = (cb_in_buffer as usize) / 2;
            let src = p_void as *const u16;
            let mut units = Vec::with_capacity(max_units);
            for i in 0..max_units {
                let u = std::ptr::read_unaligned(src.add(i));
                if u == 0 {
                    break;
                }
                units.push(u);
            }
            cfg.trace_xml_to_file = String::from_utf16_lossy(&units);
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn WSDUriEncode(
    source: LPCWSTR,
    cch_source: DWORD,
    dest_out: *mut LPWSTR,
    cch_dest_out: *mut DWORD,
) -> HRESULT {
    if dest_out.is_null() {
        return E_POINTER;
    }
    write_null_out(dest_out);
    if !cch_dest_out.is_null() {
        std::ptr::write_unaligned(cch_dest_out, 0);
    }
    if source.is_null() || cch_source == 0 {
        return E_INVALIDARG;
    }
    if (cch_source as usize) > WSD_MAX_TEXT_LENGTH {
        return E_FAIL;
    }
    let mut units = Vec::with_capacity(cch_source as usize);
    for i in 0..cch_source as usize {
        let u = std::ptr::read_unaligned(source.add(i));
        if u == 0 {
            break;
        }
        units.push(u);
    }
    let s = String::from_utf16_lossy(&units);
    let mut encoded = String::with_capacity(s.len());
    for b in s.bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    let out_ptr = dup_wide_linked(std::ptr::null_mut(), &encoded);
    if out_ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(dest_out, out_ptr);
    if !cch_dest_out.is_null() {
        std::ptr::write_unaligned(cch_dest_out, encoded.encode_utf16().count() as DWORD);
    }
    S_OK
}

pub unsafe extern "win64" fn WSDUriDecode(
    source: LPCWSTR,
    cch_source: DWORD,
    dest_out: *mut LPWSTR,
    cch_dest_out: *mut DWORD,
) -> HRESULT {
    if dest_out.is_null() {
        return E_POINTER;
    }
    write_null_out(dest_out);
    if !cch_dest_out.is_null() {
        std::ptr::write_unaligned(cch_dest_out, 0);
    }
    if source.is_null() || cch_source == 0 {
        return E_INVALIDARG;
    }
    if (cch_source as usize) > WSD_MAX_TEXT_LENGTH {
        return E_FAIL;
    }
    let mut units = Vec::with_capacity(cch_source as usize);
    for i in 0..cch_source as usize {
        let u = std::ptr::read_unaligned(source.add(i));
        if u == 0 {
            break;
        }
        units.push(u);
    }
    let s = String::from_utf16_lossy(&units);
    let bytes = s.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return E_INVALIDARG;
            }
            let h1 = (bytes[i + 1] as char).to_digit(16);
            let h2 = (bytes[i + 2] as char).to_digit(16);
            if let (Some(a), Some(b)) = (h1, h2) {
                decoded.push(((a << 4) | b) as u8);
                i += 3;
                continue;
            }
            return E_INVALIDARG;
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    let decoded_str = String::from_utf8_lossy(&decoded).into_owned();
    let out_ptr = dup_wide_linked(std::ptr::null_mut(), &decoded_str);
    if out_ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(dest_out, out_ptr);
    if !cch_dest_out.is_null() {
        std::ptr::write_unaligned(cch_dest_out, decoded_str.encode_utf16().count() as DWORD);
    }
    S_OK
}

pub unsafe extern "win64" fn WSDCopyNameList(
    p_src: *const WSD_NAME_LIST,
    pp_dst: *mut *mut WSD_NAME_LIST,
) -> HRESULT {
    if pp_dst.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_dst);
    if p_src.is_null() {
        return E_INVALIDARG;
    }
    let mut head: *mut WSD_NAME_LIST = std::ptr::null_mut();
    let mut tail: *mut WSD_NAME_LIST = std::ptr::null_mut();
    let mut cur = p_src;
    while !cur.is_null() {
        let src_node = std::ptr::read_unaligned(cur);
        let parent = if head.is_null() {
            std::ptr::null_mut()
        } else {
            head as *mut c_void
        };
        let dst_node =
            WSDAllocateLinkedMemory(parent, std::mem::size_of::<WSD_NAME_LIST>()) as *mut WSD_NAME_LIST;
        if dst_node.is_null() {
            if !head.is_null() {
                WSDFreeLinkedMemory(head as *mut c_void);
            }
            return E_OUTOFMEMORY;
        }
        let el_dup = if !src_node.Element.is_null() {
            dup_name_raw_linked(dst_node as *mut c_void, src_node.Element)
        } else {
            std::ptr::null_mut()
        };
        std::ptr::write_unaligned(
            dst_node,
            WSD_NAME_LIST {
                Next: std::ptr::null_mut(),
                Element: el_dup,
            },
        );
        if head.is_null() {
            head = dst_node;
        } else {
            let mut prev = std::ptr::read_unaligned(tail);
            prev.Next = dst_node;
            std::ptr::write_unaligned(tail, prev);
        }
        tail = dst_node;
        cur = src_node.Next;
    }
    std::ptr::write_unaligned(pp_dst, head);
    S_OK
}

pub unsafe extern "win64" fn WSDCopyEndpoint(
    p_src: *const WSD_ENDPOINT_REFERENCE,
    pp_dst: *mut *mut WSD_ENDPOINT_REFERENCE,
) -> HRESULT {
    if pp_dst.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_dst);
    if p_src.is_null() {
        return E_INVALIDARG;
    }
    let src = std::ptr::read_unaligned(p_src);
    let dst = WSDAllocateLinkedMemory(
        std::ptr::null_mut(),
        std::mem::size_of::<WSD_ENDPOINT_REFERENCE>(),
    ) as *mut WSD_ENDPOINT_REFERENCE;
    if dst.is_null() {
        return E_OUTOFMEMORY;
    }
    let addr = dup_wide_ptr_linked(dst as *mut c_void, src.Address);
    let port_type = if !src.PortType.is_null() {
        dup_name_raw_linked(dst as *mut c_void, src.PortType)
    } else {
        std::ptr::null_mut()
    };
    let svc_name = if !src.ServiceName.is_null() {
        dup_name_raw_linked(dst as *mut c_void, src.ServiceName)
    } else {
        std::ptr::null_mut()
    };
    std::ptr::write_unaligned(
        dst,
        WSD_ENDPOINT_REFERENCE {
            Address: addr,
            ReferenceProperties: WSD_REFERENCE_PROPERTIES { Any: std::ptr::null_mut() },
            ReferenceParameters: WSD_REFERENCE_PARAMETERS { Any: std::ptr::null_mut() },
            PortType: port_type,
            ServiceName: svc_name,
            Any: std::ptr::null_mut(),
        },
    );
    std::ptr::write_unaligned(pp_dst, dst);
    S_OK
}

pub unsafe extern "win64" fn WSDCompareEndpoints(
    p_ep1: *const WSD_ENDPOINT_REFERENCE,
    p_ep2: *const WSD_ENDPOINT_REFERENCE,
) -> BOOL {
    if p_ep1.is_null() || p_ep2.is_null() {
        return FALSE;
    }
    let e1 = std::ptr::read_unaligned(p_ep1);
    let e2 = std::ptr::read_unaligned(p_ep2);
    if e1.Address.is_null() || e2.Address.is_null() {
        return FALSE;
    }
    if from_wide(e1.Address) == from_wide(e2.Address) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn WSDGenerateRandomDelay(dw_max_delay: DWORD) -> DWORD {
    if dw_max_delay == 0 {
        return 0;
    }
    let mut raw = 0u32;
    libc::arc4random_buf(&mut raw as *mut u32 as *mut c_void, 4);
    raw % dw_max_delay
}

pub unsafe extern "win64" fn WSDCreateHttpTransport(
    _p_address: *mut c_void,
    pp_transport: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_transport);
    E_NOTIMPL
}

pub unsafe extern "win64" fn WSDCreateUdpTransport(
    _p_address: *mut c_void,
    pp_transport: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_transport);
    E_NOTIMPL
}

pub unsafe extern "win64" fn WSDCreateMetadataAgent(
    _p_address: *mut c_void,
    pp_agent: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_agent);
    E_NOTIMPL
}

pub unsafe extern "win64" fn WSDCreateOutboundAttachment(
    pp_attachment: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_attachment);
    E_NOTIMPL
}

pub unsafe extern "win64" fn WSDAddFirewallCheck(_p_address: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn WSDRemoveFirewallCheck(_p_address: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn WSDNotifyNetworkChange(
    _p_callback: *const c_void,
    _p_context: *mut c_void,
    p_handle: *mut HANDLE,
) -> HRESULT {
    write_null_out(p_handle);
    E_NOTIMPL
}

pub unsafe extern "win64" fn WSDCancelNetworkChangeNotify(_h_handle: HANDLE) -> HRESULT {
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};

    #[test]
    fn exports_present_in_wsdapi_table() {
        for sym in [
            "WSDCreateDiscoveryProvider",
            "WSDCreateDiscoveryProvider2",
            "WSDCreateDiscoveryPublisher",
            "WSDCreateDiscoveryPublisher2",
            "WSDCreateDeviceProxy",
            "WSDCreateDeviceHost",
            "WSDCreateHttpAddress",
            "WSDCreateUdpAddress",
            "WSDCreateHttpMessageParameters",
            "WSDCreateUdpMessageParameters",
            "WSDAllocateLinkedMemory",
            "WSDFreeLinkedMemory",
            "WSDAttachLinkedMemory",
            "WSDDetachLinkedMemory",
            "WSDGenerateFault",
            "WSDGenerateFaultEx",
            "WSDXMLCreateContext",
            "WSDXMLBuildAnyForSingleElement",
            "WSDXMLAddChild",
            "WSDXMLAddSibling",
            "WSDXMLCleanupElement",
            "WSDXMLGetValueFromAny",
            "WSDUriEncode",
            "WSDUriDecode",
        ] {
            assert!(crate::lookup("wsdapi.dll", sym).is_some(), "missing wsdapi.dll!{sym}");
        }
    }

    #[test]
    fn linked_memory_alignment_hierarchy_and_freed_parent() {
        unsafe {
            let parent = WSDAllocateLinkedMemory(std::ptr::null_mut(), 1024);
            assert!(!parent.is_null());
            assert_eq!((parent as usize) % LINKED_ALIGN, 0);

            let child = WSDAllocateLinkedMemory(parent, 512);
            assert!(!child.is_null());
            assert_eq!((child as usize) % LINKED_ALIGN, 0);

            let detached = WSDAllocateLinkedMemory(parent, 128);
            assert!(!detached.is_null());
            WSDDetachLinkedMemory(detached);

            // Free parent (frees child too, but NOT detached)
            WSDFreeLinkedMemory(parent);
            {
                let map = linked_mem().lock().unwrap_or_else(|e| e.into_inner());
                assert!(!map.contains_key(&(parent as usize)));
                assert!(!map.contains_key(&(child as usize)));
                assert!(map.contains_key(&(detached as usize)));
            }

            // Allocating against an already-freed parent must safely succeed as root (Wine test!)
            let after_free = WSDAllocateLinkedMemory(parent, 256);
            assert!(!after_free.is_null());
            assert_eq!((after_free as usize) % LINKED_ALIGN, 0);
            WSDFreeLinkedMemory(after_free);
            WSDFreeLinkedMemory(detached);

            // Alignment across 0..64 byte allocations
            let mut ptrs = Vec::new();
            for sz in 0..64 {
                let p = WSDAllocateLinkedMemory(std::ptr::null_mut(), sz);
                assert!(!p.is_null());
                assert_eq!((p as usize) % LINKED_ALIGN, 0);
                ptrs.push(p);
            }
            for p in ptrs {
                WSDFreeLinkedMemory(p);
            }
        }
    }

    #[test]
    fn xml_context_and_dom_operations() {
        unsafe {
            assert_eq!(WSDXMLCreateContext(std::ptr::null_mut()), E_POINTER);
            let mut ctx: *mut c_void = std::ptr::null_mut();
            assert_eq!(WSDXMLCreateContext(&mut ctx), S_OK);
            assert!(!ctx.is_null());

            // QI check
            let mut ctx2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(ctx, &IID_IWSDXMLContext, &mut ctx2), S_OK);
            assert_eq!(ctx2, ctx);
            com_call_release(ctx2);

            // AddNamespace + collision prefix auto-generation
            let uri1 = to_wide_z("http://example.com/ns1");
            let uri2 = to_wide_z("http://example.com/ns2");
            let pfx = to_wide_z("ex");
            let mut ns1: *mut WSDXML_NAMESPACE = std::ptr::null_mut();
            let mut ns2: *mut WSDXML_NAMESPACE = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(ctx, 3, uri1.as_ptr() as u64, pfx.as_ptr() as u64, (&mut ns1 as *mut _) as u64),
                S_OK
            );
            assert_eq!(from_wide((*ns1).PreferredPrefix), "ex");
            assert_eq!((*ns1).NamesCount, 0);
            assert!((*ns1).Names.is_null());

            assert_eq!(
                com_call_slot(ctx, 3, uri2.as_ptr() as u64, pfx.as_ptr() as u64, (&mut ns2 as *mut _) as u64),
                S_OK
            );
            assert_eq!(from_wide((*ns2).PreferredPrefix), "un0");

            // AddNameToNamespace
            let lname = to_wide_z("Device");
            let mut name_ptr: *mut WSDXML_NAME = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(ctx, 4, uri1.as_ptr() as u64, lname.as_ptr() as u64, (&mut name_ptr as *mut _) as u64),
                S_OK
            );
            assert_eq!(from_wide((*name_ptr).LocalName), "Device");
            assert_eq!(WSDXMLCompareNames(name_ptr, name_ptr), TRUE);

            // BuildAnyForSingleElement + AddChild + AddSibling + GetValueFromAny
            let val_w = to_wide_z("HelloWSD");
            let mut parent_el: *mut WSDXML_ELEMENT = std::ptr::null_mut();
            let mut child1: *mut WSDXML_ELEMENT = std::ptr::null_mut();
            let mut child2: *mut WSDXML_ELEMENT = std::ptr::null_mut();
            assert_eq!(WSDXMLBuildAnyForSingleElement(name_ptr, std::ptr::null(), &mut parent_el), S_OK);
            assert_eq!(WSDXMLBuildAnyForSingleElement(name_ptr, val_w.as_ptr(), &mut child1), S_OK);
            assert_eq!(WSDXMLBuildAnyForSingleElement(name_ptr, std::ptr::null(), &mut child2), S_OK);

            assert_eq!(WSDXMLAddChild(parent_el, child1), S_OK);
            assert_eq!(WSDXMLAddChild(child2, child1), E_INVALIDARG); // already has parent
            assert_eq!(WSDXMLAddSibling(child1, child2), S_OK);
            assert_eq!((*child1).Node.Next, child2 as *mut WSDXML_NODE);

            let mut found_val: LPCWSTR = std::ptr::null();
            assert_eq!(
                WSDXMLGetValueFromAny(uri1.as_ptr(), lname.as_ptr(), child1, &mut found_val),
                S_OK
            );
            assert_eq!(from_wide(found_val), "HelloWSD");

            assert_eq!(WSDXMLCleanupElement(parent_el), S_OK);
            WSDFreeLinkedMemory(name_ptr as *mut c_void);
            WSDFreeLinkedMemory(ns1 as *mut c_void);
            WSDFreeLinkedMemory(ns2 as *mut c_void);
            assert_eq!(com_call_release(ctx), 0);
        }
    }

    #[test]
    fn udp_and_http_address_and_message_parameters() {
        unsafe {
            let mut udp: *mut c_void = std::ptr::null_mut();
            assert_eq!(WSDCreateUdpAddress(&mut udp), S_OK);

            // Invalid addresses
            let bad = to_wide_z("not/valid");
            assert_eq!(com_call_slot(udp, 9, bad.as_ptr() as u64, 0, 0), HRESULT_WSAHOST_NOT_FOUND);
            let bad_v4_port = to_wide_z("10.20.30.40:124");
            assert_eq!(
                com_call_slot(udp, 9, bad_v4_port.as_ptr() as u64, 0, 0),
                HRESULT_WSAHOST_NOT_FOUND
            );

            // Valid IPv4
            let v4 = to_wide_z("10.20.30.40");
            assert_eq!(com_call_slot(udp, 9, v4.as_ptr() as u64, 0, 0), S_OK);
            let mut out_str: LPCWSTR = std::ptr::null();
            assert_eq!(com_call_slot(udp, 7, (&mut out_str as *mut _) as u64, 0, 0), S_OK);
            assert_eq!(from_wide(out_str), "10.20.30.40");

            // Valid bracketed IPv6 + port
            let v6p = to_wide_z("[aabb:cd::abc:567]:124");
            assert_eq!(com_call_slot(udp, 9, v6p.as_ptr() as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(udp, 7, (&mut out_str as *mut _) as u64, 0, 0), S_OK);
            assert_eq!(from_wide(out_str), "[aabb:cd::abc:567]:124");

            // Port + MessageType
            assert_eq!(com_call_slot(udp, 6, 3702, 0, 0), S_OK);
            let mut port = 0u16;
            assert_eq!(com_call_slot(udp, 5, (&mut port as *mut _) as u64, 0, 0), S_OK);
            assert_eq!(port, 3702);

            // UdpMessageParameters
            let mut mp: *mut c_void = std::ptr::null_mut();
            assert_eq!(WSDCreateUdpMessageParameters(&mut mp), S_OK);
            let mut got_local: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(mp, 3, (&mut got_local as *mut _) as u64, 0, 0), E_ABORT);

            assert_eq!(com_call_slot(mp, 4, udp as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(mp, 3, (&mut got_local as *mut _) as u64, 0, 0), S_OK);
            assert_eq!(got_local, udp);

            let mut retx = WSDUdpRetransmitParams {
                ulSendDelay: 0,
                ulRepeat: 0,
                ulRepeatMinDelay: 0,
                ulRepeatMaxDelay: 0,
                ulRepeatUpperDelay: 0,
            };
            assert_eq!(com_call_slot(mp, 9, (&mut retx as *mut _) as u64, 0, 0), S_OK);
            assert_eq!(retx.ulRepeat, 1);
            assert_eq!(retx.ulRepeatMinDelay, 50);
            assert_eq!(retx.ulRepeatMaxDelay, 250);
            assert_eq!(retx.ulRepeatUpperDelay, 450);

            assert_eq!(com_call_release(mp), 0);
            assert_eq!(com_call_release(got_local), 1);
            assert_eq!(com_call_release(udp), 0);

            // HttpAddress roundtrip
            let mut http: *mut c_void = std::ptr::null_mut();
            assert_eq!(WSDCreateHttpAddress(&mut http), S_OK);
            let url = to_wide_z("https://printer.local:8443/wsd/device");
            assert_eq!(com_call_slot(http, 4, url.as_ptr() as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(http, 10, 0, 0, 0), S_OK); // GetSecure -> S_OK
            let mut buf = [0u16; 128];
            assert_eq!(com_call_slot(http, 3, buf.as_mut_ptr() as u64, 128, 0), S_OK);
            assert_eq!(from_wide(buf.as_ptr()), "https://printer.local:8443/wsd/device");
            assert_eq!(com_call_release(http), 0);
        }
    }

    #[test]
    fn discovery_publisher_provider_fault_and_uri_codec() {
        unsafe {
            let mut pub_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(WSDCreateDiscoveryPublisher(std::ptr::null_mut(), &mut pub_obj), S_OK);
            assert_eq!(com_call_slot(pub_obj, 3, WSDAPI_ADDRESSFAMILY_IPV4 as u64, 0, 0), S_OK);
            // Setting address family twice fails with STG_E_INVALIDFUNCTION
            assert_eq!(
                com_call_slot(pub_obj, 3, WSDAPI_ADDRESSFAMILY_IPV6 as u64, 0, 0),
                STG_E_INVALIDFUNCTION
            );
            let mut ctx: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(pub_obj, 15, (&mut ctx as *mut _) as u64, 0, 0), S_OK);
            assert!(!ctx.is_null());

            // GenerateFault using publisher's XML context
            let code_w = to_wide_z("Sender");
            let sub_w = to_wide_z("InvalidMessage");
            let reason_w = to_wide_z("Malformed SOAP envelope");
            let detail_w = to_wide_z("Missing Action header");
            let mut fault: *mut WSD_SOAP_FAULT = std::ptr::null_mut();
            assert_eq!(
                WSDGenerateFault(
                    code_w.as_ptr(),
                    sub_w.as_ptr(),
                    reason_w.as_ptr(),
                    detail_w.as_ptr(),
                    ctx,
                    &mut fault,
                ),
                S_OK
            );
            assert!(!fault.is_null());
            assert_eq!(from_wide((*(*(*fault).Code).Value).LocalName), "Sender");
            assert_eq!(from_wide((*(*(*(*fault).Code).Subcode).Value).LocalName), "InvalidMessage");
            assert_eq!(from_wide((*(*(*(*fault).Reason).Text).Element).String), "Malformed SOAP envelope");
            WSDFreeLinkedMemory(fault as *mut c_void);

            com_call_release(ctx);
            assert_eq!(com_call_release(pub_obj), 0);

            // DiscoveryProvider
            let mut prov: *mut c_void = std::ptr::null_mut();
            assert_eq!(WSDCreateDiscoveryProvider(std::ptr::null_mut(), &mut prov), S_OK);
            assert_eq!(com_call_slot(prov, 3, (WSDAPI_ADDRESSFAMILY_IPV4 | WSDAPI_ADDRESSFAMILY_IPV6) as u64, 0, 0), S_OK);
            let id_w = to_wide_z("urn:uuid:12345678-1234-1234-1234-1234567890ab");
            assert_eq!(com_call_slot(prov, 6, id_w.as_ptr() as u64, 0, 0), S_OK);
            assert_eq!(com_call_release(prov), 0);

            // DeviceProxy & DeviceHost
            let local_w = to_wide_z("urn:uuid:local-host");
            let mut proxy: *mut c_void = std::ptr::null_mut();
            assert_eq!(WSDCreateDeviceProxy(id_w.as_ptr(), local_w.as_ptr(), std::ptr::null_mut(), &mut proxy), S_OK);
            assert_eq!(com_call_release(proxy), 0);
            let mut host: *mut c_void = std::ptr::null_mut();
            assert_eq!(WSDCreateDeviceHost(local_w.as_ptr(), std::ptr::null_mut(), &mut host), S_OK);
            assert_eq!(com_call_slot(host, 4, 1, 0, 0), S_OK); // Start
            assert_eq!(com_call_slot(host, 5, 0, 0, 0), S_OK); // Stop
            assert_eq!(com_call_release(host), 0);

            // URI encode / decode roundtrip
            let src = to_wide_z("hello world/a?b=c");
            let mut enc: LPWSTR = std::ptr::null_mut();
            let mut enc_len = 0u32;
            assert_eq!(WSDUriEncode(src.as_ptr(), (src.len() - 1) as u32, &mut enc, &mut enc_len), S_OK);
            assert_eq!(from_wide(enc), "hello%20world%2Fa%3Fb%3Dc");
            let mut dec: LPWSTR = std::ptr::null_mut();
            let mut dec_len = 0u32;
            assert_eq!(WSDUriDecode(enc, enc_len, &mut dec, &mut dec_len), S_OK);
            assert_eq!(from_wide(dec), "hello world/a?b=c");
            WSDFreeLinkedMemory(enc as *mut c_void);
            WSDFreeLinkedMemory(dec as *mut c_void);

            // Configuration option get/set
            let mut max_sz: DWORD = 0;
            assert_eq!(
                WSDGetConfigurationOption(WSDAPI_OPTION_MAX_INBOUND_MESSAGE_SIZE, &mut max_sz as *mut _ as _, 4),
                S_OK
            );
            assert_eq!(max_sz, 32_768);
            let new_sz: DWORD = 65_536;
            assert_eq!(
                WSDSetConfigurationOption(WSDAPI_OPTION_MAX_INBOUND_MESSAGE_SIZE, &new_sz as *const _ as _, 4),
                S_OK
            );
            assert_eq!(
                WSDGetConfigurationOption(WSDAPI_OPTION_MAX_INBOUND_MESSAGE_SIZE, &mut max_sz as *mut _ as _, 4),
                S_OK
            );
            assert_eq!(max_sz, 65_536);
        }
    }

    #[test]
    fn http_message_parameters_context_refcounting_and_clear() {
        unsafe {
            let mut mp: *mut c_void = std::ptr::null_mut();
            assert_eq!(WSDCreateHttpMessageParameters(&mut mp), S_OK);
            let mut ctx: *mut c_void = std::ptr::null_mut();
            assert_eq!(WSDXMLCreateContext(&mut ctx), S_OK);
            let ctx_obj = ctx as *mut ComObj<XmlContextInner>;
            assert_eq!(ComObj::ref_count(ctx_obj), 1);

            // SetContext retains IUnknown* (+1 -> 2)
            assert_eq!(com_call_slot(mp, 14, ctx as u64, 0, 0), S_OK);
            assert_eq!(ComObj::ref_count(ctx_obj), 2);

            // GetContext AddRefs for caller (+1 -> 3)
            let mut got: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(mp, 15, (&mut got as *mut _) as u64, 0, 0), S_OK);
            assert_eq!(got, ctx);
            assert_eq!(ComObj::ref_count(ctx_obj), 3);
            assert_eq!(com_call_release(got), 2);

            // Clear releases stored context (-1 -> 1) and resets GetContext to NULL
            assert_eq!(com_call_slot(mp, 16, 0, 0, 0), S_OK);
            assert_eq!(ComObj::ref_count(ctx_obj), 1);
            got = 0x1234usize as *mut c_void;
            assert_eq!(com_call_slot(mp, 15, (&mut got as *mut _) as u64, 0, 0), S_OK);
            assert!(got.is_null());

            // SetContext again and Drop mp -> releases stored context back to 1
            assert_eq!(com_call_slot(mp, 14, ctx as u64, 0, 0), S_OK);
            assert_eq!(ComObj::ref_count(ctx_obj), 2);
            assert_eq!(com_call_release(mp), 0);
            assert_eq!(ComObj::ref_count(ctx_obj), 1);
            assert_eq!(com_call_release(ctx), 0);
        }
    }

    #[test]
    fn concurrent_message_parameters_get_set_safe() {
        unsafe {
            let mut mp: *mut c_void = std::ptr::null_mut();
            assert_eq!(WSDCreateUdpMessageParameters(&mut mp), S_OK);
            let mut a1: *mut c_void = std::ptr::null_mut();
            let mut a2: *mut c_void = std::ptr::null_mut();
            assert_eq!(WSDCreateUdpAddress(&mut a1), S_OK);
            assert_eq!(WSDCreateUdpAddress(&mut a2), S_OK);
            assert_eq!(com_call_slot(mp, 4, a1 as u64, 0, 0), S_OK);

            let mp_addr = mp as usize;
            let a1_addr = a1 as usize;
            let a2_addr = a2 as usize;

            let setter = std::thread::spawn(move || {
                for i in 0..500 {
                    let target = if i % 2 == 0 { a1_addr } else { a2_addr };
                    assert_eq!(com_call_slot(mp_addr as *mut c_void, 4, target as u64, 0, 0), S_OK);
                }
            });
            let getter = std::thread::spawn(move || {
                for _ in 0..500 {
                    let mut out: *mut c_void = std::ptr::null_mut();
                    let hr = com_call_slot(
                        mp_addr as *mut c_void,
                        3,
                        (&mut out as *mut _) as u64,
                        0,
                        0,
                    );
                    assert_eq!(hr, S_OK);
                    assert!(!out.is_null());
                    com_call_release(out);
                }
            });
            setter.join().unwrap();
            getter.join().unwrap();

            assert_eq!(com_call_release(mp), 0);
            assert_eq!(com_call_release(a1), 0);
            assert_eq!(com_call_release(a2), 0);
        }
    }

    #[test]
    fn device_host_init_abi_retains_context_and_addresses() {
        unsafe {
            let local_w = to_wide_z("urn:uuid:host-init-test");
            let mut host: *mut c_void = std::ptr::null_mut();
            assert_eq!(WSDCreateDeviceHost(local_w.as_ptr(), std::ptr::null_mut(), &mut host), S_OK);

            let mut ctx: *mut c_void = std::ptr::null_mut();
            assert_eq!(WSDXMLCreateContext(&mut ctx), S_OK);
            let ctx_obj = ctx as *mut ComObj<XmlContextInner>;

            let mut addr: *mut c_void = std::ptr::null_mut();
            assert_eq!(WSDCreateHttpAddress(&mut addr), S_OK);
            let addr_obj = addr as *mut ComObj<HttpAddrInner>;

            // Invalid: nonzero count with null ppHostAddresses
            let hr_bad = crate::com::com_call_slot_raw(
                host,
                3,
                &[local_w.as_ptr() as u64, ctx as u64, 0, 1],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_bad, E_INVALIDARG);
            assert_eq!(ComObj::ref_count(ctx_obj), 1);

            // Valid 5-arg IWSDDeviceHost::Init(this, localId, pContext, ppHostAddresses, count)
            let addrs = [addr];
            let hr_ok = crate::com::com_call_slot_raw(
                host,
                3,
                &[
                    local_w.as_ptr() as u64,
                    ctx as u64,
                    addrs.as_ptr() as u64,
                    1,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_ok, S_OK);
            assert_eq!(ComObj::ref_count(ctx_obj), 2);
            assert_eq!(ComObj::ref_count(addr_obj), 2);

            assert_eq!(com_call_release(host), 0);
            assert_eq!(ComObj::ref_count(ctx_obj), 1);
            assert_eq!(ComObj::ref_count(addr_obj), 1);
            assert_eq!(com_call_release(ctx), 0);
            assert_eq!(com_call_release(addr), 0);
        }
    }

    #[test]
    fn uri_codec_bounds_truncated_escapes_and_trace_file_option() {
        unsafe {
            let src = to_wide_z("abc");
            let mut out: LPWSTR = std::ptr::null_mut();
            let mut out_len = 0u32;

            // Zero length -> E_INVALIDARG; huge length -> E_FAIL (no OOM abort!)
            assert_eq!(WSDUriEncode(src.as_ptr(), 0, &mut out, &mut out_len), E_INVALIDARG);
            assert_eq!(WSDUriEncode(src.as_ptr(), u32::MAX, &mut out, &mut out_len), E_FAIL);
            assert_eq!(WSDUriDecode(src.as_ptr(), 0, &mut out, &mut out_len), E_INVALIDARG);
            assert_eq!(WSDUriDecode(src.as_ptr(), u32::MAX, &mut out, &mut out_len), E_FAIL);

            // Truncated trailing '%' and '%A' must return E_INVALIDARG
            let trunc1 = to_wide_z("foo%");
            assert_eq!(
                WSDUriDecode(trunc1.as_ptr(), (trunc1.len() - 1) as u32, &mut out, &mut out_len),
                E_INVALIDARG
            );
            let trunc2 = to_wide_z("foo%2");
            assert_eq!(
                WSDUriDecode(trunc2.as_ptr(), (trunc2.len() - 1) as u32, &mut out, &mut out_len),
                E_INVALIDARG
            );

            // WSDAPI_OPTION_TRACE_XML_TO_FILE must strictly honor cb_in_buffer without overreading
            let non_nul: [u16; 4] = [b'A' as u16, b'B' as u16, b'C' as u16, b'D' as u16];
            assert_eq!(
                WSDSetConfigurationOption(
                    WSDAPI_OPTION_TRACE_XML_TO_FILE,
                    non_nul.as_ptr() as *const c_void,
                    4, // only 2 UTF-16 chars ("AB")
                ),
                S_OK
            );
            let mut read_back = [0u16; 16];
            assert_eq!(
                WSDGetConfigurationOption(
                    WSDAPI_OPTION_TRACE_XML_TO_FILE,
                    read_back.as_mut_ptr() as *mut c_void,
                    32,
                ),
                S_OK
            );
            assert_eq!(from_wide(read_back.as_ptr()), "AB");

            // Oversized cb_in_buffer rejected
            assert_eq!(
                WSDSetConfigurationOption(
                    WSDAPI_OPTION_TRACE_XML_TO_FILE,
                    non_nul.as_ptr() as *const c_void,
                    u32::MAX,
                ),
                E_INVALIDARG
            );
        }
    }

    #[test]
    fn xml_add_child_onto_element_with_text_first_child() {
        unsafe {
            let ns_uri = to_wide_z("http://example.com/xml-text-test");
            let ns_pfx = to_wide_z("t");
            let parent_local = to_wide_z("Parent");
            let child1_local = to_wide_z("Child1");
            let child2_local = to_wide_z("Child2");
            let text_val = to_wide_z("initial text");

            let mut ns = WSDXML_NAMESPACE {
                Uri: ns_uri.as_ptr(),
                PreferredPrefix: ns_pfx.as_ptr(),
                Names: std::ptr::null_mut(),
                NamesCount: 0,
                Encoding: 0,
            };
            let mut p_name = WSDXML_NAME {
                Space: &mut ns,
                LocalName: parent_local.as_ptr() as LPWSTR,
            };
            let mut c1_name = WSDXML_NAME {
                Space: &mut ns,
                LocalName: child1_local.as_ptr() as LPWSTR,
            };
            let mut c2_name = WSDXML_NAME {
                Space: &mut ns,
                LocalName: child2_local.as_ptr() as LPWSTR,
            };

            let mut parent: *mut WSDXML_ELEMENT = std::ptr::null_mut();
            let mut child1: *mut WSDXML_ELEMENT = std::ptr::null_mut();
            let mut child2: *mut WSDXML_ELEMENT = std::ptr::null_mut();
            assert_eq!(
                WSDXMLBuildAnyForSingleElement(&mut p_name, text_val.as_ptr(), &mut parent),
                S_OK
            );
            assert_eq!(
                WSDXMLBuildAnyForSingleElement(&mut c1_name, std::ptr::null(), &mut child1),
                S_OK
            );
            assert_eq!(
                WSDXMLBuildAnyForSingleElement(&mut c2_name, std::ptr::null(), &mut child2),
                S_OK
            );

            // parent.FirstChild is a 32-byte WSDXML_TEXT node; appending children must not OOB read/write
            assert_eq!((*(*parent).FirstChild).Type, WSDXML_TEXT_TYPE);
            assert_eq!(WSDXMLAddChild(parent, child1), S_OK);
            assert_eq!(WSDXMLAddChild(parent, child2), S_OK);

            let text_node = (*parent).FirstChild as *const WSDXML_TEXT;
            assert_eq!(from_wide((*text_node).Text), "initial text");
            assert_eq!((*text_node).Node.Next, child1 as *mut WSDXML_NODE);
            assert_eq!((*child1).Node.Parent, parent);
            assert_eq!((*child1).Node.Next, child2 as *mut WSDXML_NODE);
            assert_eq!((*child2).Node.Parent, parent);
            assert!((*child2).Node.Next.is_null());

            assert_eq!(WSDXMLCleanupElement(parent), S_OK);
        }
    }

    #[test]
    fn udp_address_repeated_getters_keep_stable_pointer() {
        unsafe {
            let mut udp: *mut c_void = std::ptr::null_mut();
            assert_eq!(WSDCreateUdpAddress(&mut udp), S_OK);

            let addr_w = to_wide_z("10.20.30.40");
            assert_eq!(com_call_slot(udp, 9, addr_w.as_ptr() as u64, 0, 0), S_OK);

            let mut p1: LPCWSTR = std::ptr::null();
            let mut p2: LPCWSTR = std::ptr::null();
            assert_eq!(com_call_slot(udp, 7, (&mut p1 as *mut _) as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(udp, 7, (&mut p2 as *mut _) as u64, 0, 0), S_OK);
            assert!(!p1.is_null());
            assert_eq!(p1, p2, "read-only GetTransportAddress must not reallocate/free cached pointer");
            assert_eq!(from_wide(p1), "10.20.30.40");

            let mut s1: LPCWSTR = std::ptr::null();
            let mut s2: LPCWSTR = std::ptr::null();
            assert_eq!(com_call_slot(udp, 8, TRUE as u64, (&mut s1 as *mut _) as u64, 0), S_OK);
            assert_eq!(com_call_slot(udp, 8, TRUE as u64, (&mut s2 as *mut _) as u64, 0), S_OK);
            assert!(!s1.is_null());
            assert_eq!(s1, s2, "read-only GetTransportAddressEx must not reallocate/free cached pointer");
            assert_eq!(from_wide(s1), "10.20.30.40");

            // Setting the identical address again also preserves pointer stability
            assert_eq!(com_call_slot(udp, 9, addr_w.as_ptr() as u64, 0, 0), S_OK);
            let mut p3: LPCWSTR = std::ptr::null();
            assert_eq!(com_call_slot(udp, 7, (&mut p3 as *mut _) as u64, 0, 0), S_OK);
            assert_eq!(p1, p3);

            assert_eq!(com_call_release(udp), 0);
        }
    }
}
