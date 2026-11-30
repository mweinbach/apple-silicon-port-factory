//! `IMFTopoLoader`, `MFCreateTopoLoader`, `MFGetTopoNodeCurrentType`, `MFGetService`,
//! and `MFShutdownObject` implementations for `mf.dll`.
//!
//! Based on Wine 11.23 `dlls/mf/topology_loader.c`, `dlls/mf/topology.c`, and
//! `dlls/mf/main.c` (LGPL-2.1-or-later).

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use crate::com::{
    com_call_qi, com_call_release, com_call_slot, guid, read_guid, register_vtable,
    warn_qi_failed_once, write_null_out, Guid, IID_IUnknown,
};
use crate::misc::mfplat::format_helpers::{MF_MEDIA_TYPE_AUDIO, MF_MEDIA_TYPE_VIDEO};
use crate::misc::mfplat::mft_enum::{
    MftRegisterTypeInfo, MFT_ENUM_FLAG_LOCALMFT, MFT_ENUM_FLAG_SYNCMFT,
};
use crate::misc::mfplat::{
    MFCompareFullToPartialMediaType, MFTEnumEx, IID_IMFActivate, IID_IMFGetService,
    IID_IMFShutdown, IID_IMFStreamDescriptor, MF_E_INVALIDREQUEST, MF_E_NO_MORE_TYPES,
    MF_E_UNSUPPORTED_SERVICE, MF_MT_SUBTYPE,
};
use crate::misc::ole32::CoTaskMemFree;
use crate::types::{BOOL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, FALSE, HRESULT, S_OK};

use super::source_reader::{
    update_media_type_from_upstream, IID_IMFTransform, MFT_CATEGORY_AUDIO_DECODER,
    MFT_CATEGORY_AUDIO_EFFECT, MFT_CATEGORY_OTHER, MFT_CATEGORY_VIDEO_DECODER,
    MFT_CATEGORY_VIDEO_PROCESSOR, MF_E_TOPO_CODEC_NOT_FOUND,
};
use super::{
    IID_IMFMediaSink, IID_IMFStreamSink, MFCreateTopology, MFCreateTopologyNode,
    MF_E_TOPO_UNSUPPORTED, MF_TOPOLOGY_OUTPUT_NODE, MF_TOPOLOGY_SOURCESTREAM_NODE,
    MF_TOPOLOGY_TEE_NODE, MF_TOPOLOGY_TRANSFORM_NODE, MF_TOPONODE_STREAMID,
    MF_TOPONODE_STREAM_DESCRIPTOR,
};

pub const IID_IMFTopoLoader: Guid = guid("de9a6157-f660-4643-b56a-df9f7998c7cd");

pub const MF_TOPONODE_CONNECT_METHOD: Guid = guid("494bbcf1-b031-4e38-97c4-d5422dd618dc");
pub const MF_TOPONODE_MEDIASTART: Guid = guid("835c58ea-e075-4bc7-bcba-4de000df9ae6");

pub const MF_CONNECT_DIRECT: u32 = 0x0000_0000;
pub const MF_CONNECT_ALLOW_CONVERTER: u32 = 0x0000_0001;
pub const MF_CONNECT_ALLOW_DECODER: u32 = 0x0000_0003;
pub const MF_CONNECT_AS_OPTIONAL: u32 = 0x0001_0000;

pub const MF_E_TOPO_INVALID_OPTIONAL_NODE: HRESULT = 0xC00D_520Eu32 as HRESULT;
pub const MF_E_TOPO_CANNOT_CONNECT: HRESULT = 0xC00D_5213u32 as HRESULT;

const MFT_SET_TYPE_TEST_ONLY: u32 = 0x0000_0001;

// ============================================================================
// MFGetService & MFShutdownObject (mf/main.c)
// ============================================================================

/// Query a service interface through `IMFGetService` on `punk_object`.
/// Based on Wine 11.23 `dlls/mf/main.c` `MFGetService` (LGPL-2.1-or-later).
pub(super) unsafe fn mf_get_service(
    punk_object: *mut c_void,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv_object: *mut *mut c_void,
) -> HRESULT {
    if !ppv_object.is_null() {
        write_null_out(ppv_object);
    }
    if punk_object.is_null() || ppv_object.is_null() {
        return E_POINTER;
    }
    let (Some(svc), Some(iid)) = (read_guid(guid_service), read_guid(riid)) else {
        return E_POINTER;
    };

    let mut gs: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(punk_object, &IID_IMFGetService, &mut gs);
    if hr < 0 || gs.is_null() {
        return if hr == E_NOINTERFACE {
            MF_E_UNSUPPORTED_SERVICE
        } else {
            hr
        };
    }
    let ghr = com_call_slot(
        gs,
        3,
        (&svc as *const Guid) as u64,
        (&iid as *const Guid) as u64,
        ppv_object as u64,
    );
    com_call_release(gs);
    ghr
}

/// Call `IMFShutdown::Shutdown` if `p_unk` implements `IMFShutdown`.
/// Based on Wine 11.23 `dlls/mf/main.c` `MFShutdownObject` (LGPL-2.1-or-later).
pub(super) unsafe fn mf_shutdown_object(p_unk: *mut c_void) -> HRESULT {
    if p_unk.is_null() {
        return S_OK;
    }
    let mut sd: *mut c_void = std::ptr::null_mut();
    if com_call_qi(p_unk, &IID_IMFShutdown, &mut sd) >= 0 && !sd.is_null() {
        // IMFShutdown::Shutdown = slot 3
        let _ = com_call_slot(sd, 3, 0, 0, 0);
        com_call_release(sd);
    }
    S_OK
}

// ============================================================================
// MFGetTopoNodeCurrentType (mf/topology.c)
// ============================================================================

unsafe fn get_node_type(node: *mut c_void) -> Result<u32, HRESULT> {
    let mut nt: u32 = 0;
    let hr = com_call_slot(node, 35, (&mut nt as *mut u32) as u64, 0, 0);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(nt)
    }
}

const MAX_TEE_NODE_DEPTH: usize = 32;

/// Retrieve the current media type of a topology node stream.
/// Based on Wine 11.23 `dlls/mf/topology.c` `MFGetTopoNodeCurrentType` (LGPL-2.1-or-later).
pub(super) unsafe fn mf_get_topo_node_current_type(
    p_node: *mut c_void,
    dw_stream_index: u32,
    f_output: BOOL,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    mf_get_topo_node_current_type_depth(p_node, dw_stream_index, f_output, pp_type, 0)
}

unsafe fn mf_get_topo_node_current_type_depth(
    p_node: *mut c_void,
    dw_stream_index: u32,
    f_output: BOOL,
    pp_type: *mut *mut c_void,
    depth: usize,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    if p_node.is_null() {
        return E_POINTER;
    }

    let node_type = match get_node_type(p_node) {
        Ok(t) => t,
        Err(hr) => return hr,
    };

    match node_type {
        MF_TOPOLOGY_SOURCESTREAM_NODE => {
            if f_output == FALSE {
                return E_INVALIDARG;
            }
            let mut sd: *mut c_void = std::ptr::null_mut();
            // IMFAttributes::GetUnknown = slot 17
            let hr = com_call_slot(
                p_node,
                17,
                (&MF_TOPONODE_STREAM_DESCRIPTOR as *const Guid) as u64,
                (&IID_IMFStreamDescriptor as *const Guid) as u64,
                (&mut sd as *mut *mut c_void) as u64,
            );
            if hr < 0 || sd.is_null() {
                return hr;
            }
            let mut handler: *mut c_void = std::ptr::null_mut();
            let hr = com_call_slot(sd, 34, (&mut handler as *mut *mut c_void) as u64, 0, 0);
            com_call_release(sd);
            if hr < 0 || handler.is_null() {
                return hr;
            }
            let hr = com_call_slot(handler, 7, pp_type as u64, 0, 0);
            com_call_release(handler);
            hr
        }
        MF_TOPOLOGY_OUTPUT_NODE => {
            if f_output != FALSE {
                return E_INVALIDARG;
            }
            let mut obj: *mut c_void = std::ptr::null_mut();
            let hr = com_call_slot(p_node, 34, (&mut obj as *mut *mut c_void) as u64, 0, 0);
            if hr < 0 || obj.is_null() {
                return hr;
            }
            let mut ss: *mut c_void = std::ptr::null_mut();
            let hr = com_call_qi(obj, &IID_IMFStreamSink, &mut ss);
            com_call_release(obj);
            if hr < 0 || ss.is_null() {
                return hr;
            }
            let mut handler: *mut c_void = std::ptr::null_mut();
            let hr = com_call_slot(ss, 9, (&mut handler as *mut *mut c_void) as u64, 0, 0);
            com_call_release(ss);
            if hr < 0 || handler.is_null() {
                return hr;
            }
            let hr = com_call_slot(handler, 7, pp_type as u64, 0, 0);
            com_call_release(handler);
            hr
        }
        MF_TOPOLOGY_TRANSFORM_NODE => {
            let mut obj: *mut c_void = std::ptr::null_mut();
            let hr = com_call_slot(p_node, 34, (&mut obj as *mut *mut c_void) as u64, 0, 0);
            if hr < 0 || obj.is_null() {
                return hr;
            }
            let mut mft: *mut c_void = std::ptr::null_mut();
            let hr = com_call_qi(obj, &IID_IMFTransform, &mut mft);
            com_call_release(obj);
            if hr < 0 || mft.is_null() {
                return hr;
            }
            // GetOutputCurrentType = slot 18, GetInputCurrentType = slot 17
            let slot = if f_output != FALSE { 18 } else { 17 };
            let hr = com_call_slot(mft, slot, dw_stream_index as u64, pp_type as u64, 0);
            com_call_release(mft);
            hr
        }
        MF_TOPOLOGY_TEE_NODE => {
            if depth >= MAX_TEE_NODE_DEPTH {
                return MF_E_INVALIDREQUEST;
            }
            let mut up: *mut c_void = std::ptr::null_mut();
            let mut up_idx: u32 = 0;
            let hr = com_call_slot(
                p_node,
                42,
                0,
                (&mut up as *mut *mut c_void) as u64,
                (&mut up_idx as *mut u32) as u64,
            );
            if hr < 0 || up.is_null() {
                return hr;
            }
            let res = mf_get_topo_node_current_type_depth(
                up,
                up_idx,
                crate::types::TRUE,
                pp_type,
                depth + 1,
            );
            com_call_release(up);
            res
        }
        _ => MF_E_INVALIDREQUEST,
    }
}

// ============================================================================
// IMFTopoLoader COM Object (mf/topology_loader.c)
// ============================================================================

#[repr(C)]
struct TopoLoaderObj {
    vtbl: *const usize,
    refs: AtomicU32,
}

#[inline]
unsafe fn loader_ref<'a>(this: usize) -> Option<&'a TopoLoaderObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const TopoLoaderObj))
    }
}

unsafe extern "win64" fn loader_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(obj) = loader_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IMFTopoLoader {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("IMFTopoLoader", &iid);
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn loader_add_ref(this: usize) -> u32 {
    let Some(obj) = loader_ref(this) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn loader_release(this: usize) -> u32 {
    let Some(obj) = loader_ref(this) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut TopoLoaderObj));
        0
    } else {
        prev.saturating_sub(1)
    }
}

/// Resolve `IMFActivate` objects and ensure standard default attributes on cloned nodes.
unsafe fn resolve_node_object_and_attrs(node: *mut c_void) -> Result<(), HRESULT> {
    let node_type = get_node_type(node)?;

    match node_type {
        MF_TOPOLOGY_SOURCESTREAM_NODE => {
            // Default MF_TOPONODE_MEDIASTART = 0 if unset.
            let mut dummy: u64 = 0;
            if com_call_slot(
                node,
                8,
                (&MF_TOPONODE_MEDIASTART as *const Guid) as u64,
                (&mut dummy as *mut u64) as u64,
                0,
            ) < 0
            {
                let _ = com_call_slot(
                    node,
                    22,
                    (&MF_TOPONODE_MEDIASTART as *const Guid) as u64,
                    0,
                    0,
                );
            }
        }
        MF_TOPOLOGY_OUTPUT_NODE => {
            // Reject MF_CONNECT_AS_OPTIONAL on output nodes (Wine topology_loader.c).
            let mut method: u32 = 0;
            if com_call_slot(
                node,
                7,
                (&MF_TOPONODE_CONNECT_METHOD as *const Guid) as u64,
                (&mut method as *mut u32) as u64,
                0,
            ) >= 0
                && (method & MF_CONNECT_AS_OPTIONAL) != 0
            {
                return Err(MF_E_TOPO_INVALID_OPTIONAL_NODE);
            }

            // Default MF_TOPONODE_STREAMID = 0 if unset.
            let mut stream_id: u32 = 0;
            if com_call_slot(
                node,
                7,
                (&MF_TOPONODE_STREAMID as *const Guid) as u64,
                (&mut stream_id as *mut u32) as u64,
                0,
            ) < 0
            {
                let _ = com_call_slot(
                    node,
                    21,
                    (&MF_TOPONODE_STREAMID as *const Guid) as u64,
                    0,
                    0,
                );
                stream_id = 0;
            }

            // Activate IMFActivate -> IMFStreamSink (or IMFMediaSink::GetStreamSinkById).
            let mut obj: *mut c_void = std::ptr::null_mut();
            if com_call_slot(node, 34, (&mut obj as *mut *mut c_void) as u64, 0, 0) >= 0
                && !obj.is_null()
            {
                let mut ss_check: *mut c_void = std::ptr::null_mut();
                if com_call_qi(obj, &IID_IMFStreamSink, &mut ss_check) >= 0 && !ss_check.is_null() {
                    com_call_release(ss_check);
                } else {
                    let mut act: *mut c_void = std::ptr::null_mut();
                    if com_call_qi(obj, &IID_IMFActivate, &mut act) >= 0 && !act.is_null() {
                        let mut ss: *mut c_void = std::ptr::null_mut();
                        let mut sink: *mut c_void = std::ptr::null_mut();
                        if com_call_slot(
                            act,
                            33,
                            (&IID_IMFMediaSink as *const Guid) as u64,
                            (&mut sink as *mut *mut c_void) as u64,
                            0,
                        ) >= 0
                            && !sink.is_null()
                        {
                            // IMFMediaSink::GetStreamSinkById = slot 8, fallback GetStreamSinkByIndex = slot 7
                            if com_call_slot(
                                sink,
                                8,
                                stream_id as u64,
                                (&mut ss as *mut *mut c_void) as u64,
                                0,
                            ) < 0
                            {
                                let _ = com_call_slot(
                                    sink,
                                    7,
                                    0,
                                    (&mut ss as *mut *mut c_void) as u64,
                                    0,
                                );
                            }
                            com_call_release(sink);
                        } else {
                            let _ = com_call_slot(
                                act,
                                33,
                                (&IID_IMFStreamSink as *const Guid) as u64,
                                (&mut ss as *mut *mut c_void) as u64,
                                0,
                            );
                        }
                        com_call_release(act);
                        if !ss.is_null() {
                            let _ = com_call_slot(node, 33, ss as usize as u64, 0, 0);
                            com_call_release(ss);
                        } else {
                            com_call_release(obj);
                            return Err(MF_E_TOPO_CANNOT_CONNECT);
                        }
                    }
                }
                com_call_release(obj);
            }
        }
        MF_TOPOLOGY_TRANSFORM_NODE => {
            let mut obj: *mut c_void = std::ptr::null_mut();
            if com_call_slot(node, 34, (&mut obj as *mut *mut c_void) as u64, 0, 0) >= 0
                && !obj.is_null()
            {
                let mut mft_check: *mut c_void = std::ptr::null_mut();
                if com_call_qi(obj, &IID_IMFTransform, &mut mft_check) >= 0 && !mft_check.is_null()
                {
                    com_call_release(mft_check);
                } else {
                    let mut act: *mut c_void = std::ptr::null_mut();
                    if com_call_qi(obj, &IID_IMFActivate, &mut act) >= 0 && !act.is_null() {
                        let mut mft: *mut c_void = std::ptr::null_mut();
                        let ahr = com_call_slot(
                            act,
                            33,
                            (&IID_IMFTransform as *const Guid) as u64,
                            (&mut mft as *mut *mut c_void) as u64,
                            0,
                        );
                        com_call_release(act);
                        if ahr >= 0 && !mft.is_null() {
                            let _ = com_call_slot(node, 33, mft as usize as u64, 0, 0);
                            com_call_release(mft);
                        } else {
                            com_call_release(obj);
                            return Err(MF_E_TOPO_CANNOT_CONNECT);
                        }
                    }
                }
                com_call_release(obj);
            }
        }
        _ => {}
    }

    Ok(())
}

/// Try negotiating `up_mt` directly onto `down_node` (output sink or transform).
/// Returns `Ok(true)` if direct connection succeeded, `Ok(false)` if format incompatible.
unsafe fn try_direct_connect(
    up_mt: *mut c_void,
    down_node: *mut c_void,
    down_stream: u32,
) -> Result<bool, HRESULT> {
    let down_type = get_node_type(down_node)?;
    match down_type {
        MF_TOPOLOGY_OUTPUT_NODE => {
            let mut obj: *mut c_void = std::ptr::null_mut();
            if com_call_slot(down_node, 34, (&mut obj as *mut *mut c_void) as u64, 0, 0) < 0
                || obj.is_null()
            {
                return Ok(true);
            }
            let mut ss: *mut c_void = std::ptr::null_mut();
            let qhr = com_call_qi(obj, &IID_IMFStreamSink, &mut ss);
            com_call_release(obj);
            if qhr < 0 || ss.is_null() {
                return Ok(true);
            }
            let mut handler: *mut c_void = std::ptr::null_mut();
            let hhr = com_call_slot(ss, 9, (&mut handler as *mut *mut c_void) as u64, 0, 0);
            com_call_release(ss);
            if hhr < 0 || handler.is_null() {
                return Ok(true);
            }

            // Check IsMediaTypeSupported(up_mt, NULL) -> SetCurrentMediaType(up_mt)
            let sup = com_call_slot(handler, 3, up_mt as usize as u64, 0, 0);
            if sup >= 0 {
                let set_hr = com_call_slot(handler, 6, up_mt as usize as u64, 0, 0);
                com_call_release(handler);
                return Ok(set_hr >= 0);
            }
            com_call_release(handler);
            Ok(false)
        }
        MF_TOPOLOGY_TRANSFORM_NODE => {
            let mut obj: *mut c_void = std::ptr::null_mut();
            if com_call_slot(down_node, 34, (&mut obj as *mut *mut c_void) as u64, 0, 0) < 0
                || obj.is_null()
            {
                return Ok(true);
            }
            let mut mft: *mut c_void = std::ptr::null_mut();
            let qhr = com_call_qi(obj, &IID_IMFTransform, &mut mft);
            com_call_release(obj);
            if qhr < 0 || mft.is_null() {
                return Ok(true);
            }
            let hr = com_call_slot(mft, 15, down_stream as u64, up_mt as usize as u64, 0);
            com_call_release(mft);
            Ok(hr >= 0)
        }
        MF_TOPOLOGY_TEE_NODE => Ok(true),
        _ => Ok(false),
    }
}

/// Read desired downstream target major/subtype hints from `down_node` (if available).
unsafe fn get_downstream_hint(down_node: *mut c_void) -> Option<(Guid, Guid)> {
    let down_type = get_node_type(down_node).ok()?;
    if down_type != MF_TOPOLOGY_OUTPUT_NODE {
        return None;
    }
    let mut obj: *mut c_void = std::ptr::null_mut();
    if com_call_slot(down_node, 34, (&mut obj as *mut *mut c_void) as u64, 0, 0) < 0 || obj.is_null()
    {
        return None;
    }
    let mut ss: *mut c_void = std::ptr::null_mut();
    let qhr = com_call_qi(obj, &IID_IMFStreamSink, &mut ss);
    com_call_release(obj);
    if qhr < 0 || ss.is_null() {
        return None;
    }
    let mut handler: *mut c_void = std::ptr::null_mut();
    let hhr = com_call_slot(ss, 9, (&mut handler as *mut *mut c_void) as u64, 0, 0);
    com_call_release(ss);
    if hhr < 0 || handler.is_null() {
        return None;
    }
    let mut major = Guid::ZERO;
    let _ = com_call_slot(handler, 8, (&mut major as *mut Guid) as u64, 0, 0);
    let mut sub = Guid::ZERO;
    let mut mt: *mut c_void = std::ptr::null_mut();
    if (com_call_slot(handler, 7, (&mut mt as *mut *mut c_void) as u64, 0, 0) >= 0
        || com_call_slot(handler, 5, 0, (&mut mt as *mut *mut c_void) as u64, 0) >= 0)
        && !mt.is_null()
    {
        let _ = com_call_slot(
            mt,
            10,
            (&MF_MT_SUBTYPE as *const Guid) as u64,
            (&mut sub as *mut Guid) as u64,
            0,
        );
        com_call_release(mt);
    }
    com_call_release(handler);
    if major != Guid::ZERO {
        Some((major, sub))
    } else {
        None
    }
}

/// Attempt to insert an `MF_TOPOLOGY_TRANSFORM_NODE` via `MFTEnumEx` between `up_node:up_stream`
/// and `down_node:down_stream` when direct connection failed.
unsafe fn try_insert_transform(
    out_topo: *mut c_void,
    up_node: *mut c_void,
    up_stream: u32,
    up_mt: *mut c_void,
    down_node: *mut c_void,
    down_stream: u32,
) -> HRESULT {
    // Respect MF_TOPONODE_CONNECT_METHOD when explicitly set to MF_CONNECT_DIRECT.
    let mut method: u32 = MF_CONNECT_ALLOW_DECODER;
    if com_call_slot(
        up_node,
        7,
        (&MF_TOPONODE_CONNECT_METHOD as *const Guid) as u64,
        (&mut method as *mut u32) as u64,
        0,
    ) >= 0
        && (method & (MF_CONNECT_ALLOW_CONVERTER | MF_CONNECT_ALLOW_DECODER)) == 0
    {
        return MF_E_TOPO_CANNOT_CONNECT;
    }

    let mut in_major = Guid::ZERO;
    let mut in_sub = Guid::ZERO;
    let _ = com_call_slot(up_mt, 33, (&mut in_major as *mut Guid) as u64, 0, 0);
    let _ = com_call_slot(
        up_mt,
        10,
        (&MF_MT_SUBTYPE as *const Guid) as u64,
        (&mut in_sub as *mut Guid) as u64,
        0,
    );

    let categories: &[Guid] = if in_major == MF_MEDIA_TYPE_VIDEO {
        &[MFT_CATEGORY_VIDEO_DECODER, MFT_CATEGORY_VIDEO_PROCESSOR]
    } else if in_major == MF_MEDIA_TYPE_AUDIO {
        &[MFT_CATEGORY_AUDIO_DECODER, MFT_CATEGORY_AUDIO_EFFECT]
    } else {
        &[MFT_CATEGORY_OTHER]
    };

    let in_info = MftRegisterTypeInfo {
        guid_major_type: in_major,
        guid_subtype: in_sub,
    };
    let out_hint = get_downstream_hint(down_node);
    let out_info = out_hint.map(|(m, s)| MftRegisterTypeInfo {
        guid_major_type: m,
        guid_subtype: s,
    });
    let out_ptr: *const MftRegisterTypeInfo = match &out_info {
        Some(info) => info as *const MftRegisterTypeInfo,
        None => std::ptr::null(),
    };

    let flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT;
    for cat in categories {
        let mut activates: *mut *mut c_void = std::ptr::null_mut();
        let mut count: u32 = 0;
        if MFTEnumEx(cat, flags, &in_info, out_ptr, &mut activates, &mut count) < 0
            || activates.is_null()
        {
            continue;
        }

        let mut chosen_mft: *mut c_void = std::ptr::null_mut();
        for i in 0..count as usize {
            let act = std::ptr::read_unaligned(activates.add(i));
            if act.is_null() {
                continue;
            }
            if chosen_mft.is_null() {
                let mut mft: *mut c_void = std::ptr::null_mut();
                if com_call_slot(
                    act,
                    33,
                    (&IID_IMFTransform as *const Guid) as u64,
                    (&mut mft as *mut *mut c_void) as u64,
                    0,
                ) >= 0
                    && !mft.is_null()
                {
                    if com_call_slot(mft, 15, 0, up_mt as usize as u64, 0) >= 0 {
                        // Enumerate MFT available output types and test each against downstream!
                        let mut oi: u32 = 0;
                        let mut connected = false;
                        loop {
                            let mut cand: *mut c_void = std::ptr::null_mut();
                            let ghr = com_call_slot(
                                mft,
                                14,
                                0,
                                oi as u64,
                                (&mut cand as *mut *mut c_void) as u64,
                            );
                            if ghr < 0 || cand.is_null() {
                                break;
                            }
                            oi += 1;
                            update_media_type_from_upstream(cand, up_mt, false);
                            if com_call_slot(
                                mft,
                                16,
                                0,
                                cand as usize as u64,
                                MFT_SET_TYPE_TEST_ONLY as u64,
                            ) >= 0
                                && matches!(try_direct_connect(cand, down_node, down_stream), Ok(true))
                                && com_call_slot(mft, 16, 0, cand as usize as u64, 0) >= 0
                            {
                                connected = true;
                                com_call_release(cand);
                                break;
                            }
                            com_call_release(cand);
                        }
                        if connected {
                            chosen_mft = mft;
                        } else {
                            com_call_release(mft);
                        }
                    } else {
                        com_call_release(mft);
                    }
                }
            }
            com_call_release(act);
        }
        CoTaskMemFree(activates as *mut c_void);

        if !chosen_mft.is_null() {
            // Splice new MF_TOPOLOGY_TRANSFORM_NODE between up_node and down_node!
            let mut xform_node: *mut c_void = std::ptr::null_mut();
            let hr = MFCreateTopologyNode(MF_TOPOLOGY_TRANSFORM_NODE, &mut xform_node);
            if hr < 0 || xform_node.is_null() {
                com_call_release(chosen_mft);
                return hr;
            }
            let _ = com_call_slot(xform_node, 33, chosen_mft as usize as u64, 0, 0);
            com_call_release(chosen_mft);

            let _ = com_call_slot(out_topo, 34, xform_node as usize as u64, 0, 0);
            // Disconnect old direct edge and connect up_node -> xform_node -> down_node.
            let _ = com_call_slot(up_node, 41, up_stream as u64, 0, 0);
            let _ = com_call_slot(
                up_node,
                40,
                up_stream as u64,
                xform_node as usize as u64,
                0,
            );
            let _ = com_call_slot(
                xform_node,
                40,
                0,
                down_node as usize as u64,
                down_stream as u64,
            );
            com_call_release(xform_node);
            return S_OK;
        }
    }

    let _ = (MF_CONNECT_DIRECT, MF_E_NO_MORE_TYPES, MFCompareFullToPartialMediaType);
    MF_E_TOPO_CODEC_NOT_FOUND
}

unsafe extern "win64" fn loader_load(
    this: usize,
    p_input_topo: *mut c_void,
    pp_output_topo: *mut *mut c_void,
    _p_current_topo: *mut c_void,
) -> HRESULT {
    if pp_output_topo.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_output_topo);
    if loader_ref(this).is_none() || p_input_topo.is_null() {
        return E_POINTER;
    }

    // Clone the input topology (copies topology attributes, nodes, TOPOIDs, and connections).
    let mut out_topo: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateTopology(&mut out_topo);
    if hr < 0 || out_topo.is_null() {
        return hr;
    }
    // IMFTopology::CloneFrom = slot 39
    let hr = com_call_slot(out_topo, 39, p_input_topo as usize as u64, 0, 0);
    if hr < 0 {
        com_call_release(out_topo);
        return hr;
    }

    // Snapshot nodes in cloned topology.
    let mut node_count: u16 = 0;
    let hr = com_call_slot(out_topo, 36, (&mut node_count as *mut u16) as u64, 0, 0);
    if hr < 0 {
        com_call_release(out_topo);
        return hr;
    }

    let mut nodes: Vec<*mut c_void> = Vec::with_capacity(node_count as usize);
    let mut has_source = false;
    for i in 0..node_count {
        let mut node: *mut c_void = std::ptr::null_mut();
        if com_call_slot(
            out_topo,
            37,
            i as u64,
            (&mut node as *mut *mut c_void) as u64,
            0,
        ) >= 0
            && !node.is_null()
        {
            if let Ok(MF_TOPOLOGY_SOURCESTREAM_NODE) = get_node_type(node) {
                has_source = true;
            }
            nodes.push(node);
        }
    }

    if !has_source {
        for n in nodes {
            com_call_release(n);
        }
        com_call_release(out_topo);
        return MF_E_TOPO_UNSUPPORTED;
    }

    // Pass 1: resolve IMFActivate objects and propagate default node attributes.
    for &node in &nodes {
        if let Err(err_hr) = resolve_node_object_and_attrs(node) {
            for n in nodes {
                com_call_release(n);
            }
            com_call_release(out_topo);
            return err_hr;
        }
    }

    // Pass 2: negotiate media types along every outgoing connection, inserting MFTs when needed.
    for &up_node in &nodes {
        let mut out_count: u32 = 0;
        let _ = com_call_slot(up_node, 39, (&mut out_count as *mut u32) as u64, 0, 0);
        for out_idx in 0..out_count {
            let mut down_node: *mut c_void = std::ptr::null_mut();
            let mut down_stream: u32 = 0;
            if com_call_slot(
                up_node,
                43,
                out_idx as u64,
                (&mut down_node as *mut *mut c_void) as u64,
                (&mut down_stream as *mut u32) as u64,
            ) < 0
                || down_node.is_null()
            {
                continue;
            }

            let mut up_mt: *mut c_void = std::ptr::null_mut();
            let got_mt =
                mf_get_topo_node_current_type(up_node, out_idx, crate::types::TRUE, &mut up_mt) >= 0
                    && !up_mt.is_null();

            if got_mt {
                match try_direct_connect(up_mt, down_node, down_stream) {
                    Ok(true) => {}
                    Ok(false) => {
                        let insert_hr = try_insert_transform(
                            out_topo,
                            up_node,
                            out_idx,
                            up_mt,
                            down_node,
                            down_stream,
                        );
                        if insert_hr < 0 {
                            com_call_release(up_mt);
                            com_call_release(down_node);
                            for n in nodes {
                                com_call_release(n);
                            }
                            com_call_release(out_topo);
                            return insert_hr;
                        }
                    }
                    Err(err_hr) => {
                        com_call_release(up_mt);
                        com_call_release(down_node);
                        for n in nodes {
                            com_call_release(n);
                        }
                        com_call_release(out_topo);
                        return err_hr;
                    }
                }
                com_call_release(up_mt);
            }
            com_call_release(down_node);
        }
    }

    for n in nodes {
        com_call_release(n);
    }
    std::ptr::write_unaligned(pp_output_topo, out_topo);
    S_OK
}

fn topo_loader_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            loader_qi as *const () as usize,
            loader_add_ref as *const () as usize,
            loader_release as *const () as usize,
            loader_load as *const () as usize,
        ])
    })
}

pub(super) unsafe fn create_topo_loader(pp_obj: *mut *mut c_void) -> HRESULT {
    if pp_obj.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_obj);
    let raw = Box::into_raw(Box::new(TopoLoaderObj {
        vtbl: topo_loader_vtable().as_ptr(),
        refs: AtomicU32::new(1),
    })) as *mut c_void;
    std::ptr::write_unaligned(pp_obj, raw);
    S_OK
}
