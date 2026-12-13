//! Unit tests for `mf.dll` (`IMFTopologyNode`, `IMFTopology`, `IMFCollection`,
//! `MFCreateSampleGrabberSinkActivate`, `IMFPresentationClock`, `IMFMediaSession`).

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use super::*;
use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, guid,
    read_guid, register_vtable, write_null_out, Guid, IID_IUnknown,
};
use crate::misc::mfplat::{
    IID_IMFActivate, IID_IMFCollection, IID_IMFGetService, IID_IMFMediaEventGenerator,
    IID_IMFShutdown, MFCreateAttributes, MFCreateEventQueue, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreatePresentationDescriptor, MFCreateSample, MFCreateStreamDescriptor,
    MF_EVENT_FLAG_NO_WAIT, MF_E_INVALIDINDEX, MF_E_INVALIDREQUEST, MF_E_INVALIDSTREAMNUMBER,
    MF_E_INVALIDTYPE, MF_E_INVALID_STATE_TRANSITION, MF_E_NOT_FOUND, MF_E_NO_CLOCK, MF_E_SHUTDOWN,
    MF_E_STREAMSINKS_FIXED, MF_E_UNSUPPORTED_SERVICE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, HRESULT, S_OK};

pub(crate) struct TestPlatform;

impl TestPlatform {
    pub(crate) fn start() -> Self {
        use crate::misc::mfplat::{MFStartup, MF_VERSION};
        assert_eq!(unsafe { MFStartup(MF_VERSION, 0) }, crate::types::S_OK);
        Self
    }
}

impl Drop for TestPlatform {
    fn drop(&mut self) {
        unsafe {
            let _ = crate::misc::mfplat::MFShutdown();
        }
    }
}

unsafe fn vslot<F: Copy>(obj: *mut c_void, idx: usize) -> F {
    let vt = std::ptr::read_unaligned(obj as *const *const usize);
    std::mem::transmute_copy(&std::ptr::read_unaligned(vt.add(idx)))
}

#[test]
fn named_property_store_uses_a_named_interface_and_owns_copied_values() {
    use crate::misc::ole32::PropVariantClear;
    use crate::misc::oleaut32::SysFreeString;
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::E_POINTER;
    use std::ptr::{addr_of_mut, null_mut};
    unsafe {
        type Factory = unsafe extern "win64" fn(*mut *mut c_void) -> HRESULT;
        let factory: Factory = CreateNamedPropertyStore;
        assert_eq!(
            crate::lookup("mf.dll", "CreateNamedPropertyStore"),
            Some(factory as *const ())
        );
        assert_eq!(factory(null_mut()), E_POINTER);
        let mut bytes = [0xa5u8; 9];
        let out = bytes.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(factory(out), S_OK);
        assert_eq!(bytes[0], 0xa5);
        let store = ComPtr::from_raw(out.read_unaligned()).unwrap();
        let named = guid("71604b0f-97b0-4764-8577-2f13e98a1422");
        assert_eq!(store.query_interface(&named).unwrap().as_ptr(), store.as_ptr());
        let key = to_wide_z("Title");
        let mut text = to_wide_z("Original");
        let input = [31u64, text.as_ptr() as u64, 0]; // VT_LPWSTR
        let name = key.as_ptr() as u64;
        let mut count = 0u32;
        assert_eq!(com_call_slot(store.as_ptr(), 5, addr_of_mut!(count) as u64, 0, 0), S_OK);
        assert_eq!(count, 0);
        assert_eq!(com_call_slot(store.as_ptr(), 4, name, input.as_ptr() as u64, 0), S_OK);
        text[0] = b'X' as u16;
        assert_eq!(com_call_slot(store.as_ptr(), 5, addr_of_mut!(count) as u64, 0, 0), S_OK);
        assert_eq!(count, 1);
        let mut result = [0u64; 3];
        assert_eq!(com_call_slot(store.as_ptr(), 3, name, result.as_mut_ptr() as u64, 0), S_OK);
        let mut bstr = null_mut::<u16>();
        assert_eq!(com_call_slot(store.as_ptr(), 6, 0, addr_of_mut!(bstr) as u64, 0), S_OK);
        drop(store);
        assert_eq!(result[0] as u16, 31);
        assert_eq!(from_wide(result[1] as *const u16), "Original");
        assert_eq!(from_wide(bstr), "Title");
        SysFreeString(bstr);
        assert_eq!(PropVariantClear(result.as_mut_ptr().cast()), S_OK);
    }
}

#[test]
fn topology_nodes_connections_cycle_rejection_collections_and_clone() {
    unsafe {
        assert!(crate::lookup("mf.dll", "MFCreateTopologyNode").is_some());
        assert!(crate::lookup("mf.dll", "MFCreateTopology").is_some());

        let mut bad: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopologyNode(99, &mut bad), E_INVALIDARG);
        assert!(bad.is_null());

        let mut src_node: *mut c_void = std::ptr::null_mut();
        let mut xform_node: *mut c_void = std::ptr::null_mut();
        let mut out_node: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &mut src_node), S_OK);
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_TRANSFORM_NODE, &mut xform_node), S_OK);
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut out_node), S_OK);

        let set_obj: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vslot(src_node, 33);
        let get_obj: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vslot(src_node, 34);
        let get_type: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(src_node, 35);
        let get_id: unsafe extern "win64" fn(*mut c_void, *mut u64) -> HRESULT = vslot(src_node, 36);
        let get_in_cnt: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(src_node, 38);
        let get_out_cnt: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(src_node, 39);
        let connect_out: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void, u32) -> HRESULT = vslot(src_node, 40);
        let disconnect_out: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(src_node, 41);
        let get_in: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void, *mut u32) -> HRESULT = vslot(src_node, 42);
        let get_out: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void, *mut u32) -> HRESULT = vslot(src_node, 43);
        let set_out_mt: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(src_node, 44);
        let get_out_mt: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(src_node, 45);
        let set_in_mt: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(src_node, 46);
        let get_in_mt: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(src_node, 47);

        let mut ty = 99u32;
        assert_eq!(get_type(src_node, &mut ty), S_OK);
        assert_eq!(ty, MF_TOPOLOGY_SOURCESTREAM_NODE);

        let (mut id1, mut id2, mut id3) = (0u64, 0u64, 0u64);
        assert_eq!(get_id(src_node, &mut id1), S_OK);
        assert_eq!(get_id(xform_node, &mut id2), S_OK);
        assert_eq!(get_id(out_node, &mut id3), S_OK);
        assert!(id1 != 0 && id2 != 0 && id3 != 0 && id1 != id2 && id2 != id3);

        let mut got_obj: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_obj(src_node, &mut got_obj), E_FAIL);
        let mut marker_obj: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut marker_obj, 1), S_OK);
        assert_eq!(set_obj(src_node, marker_obj), S_OK);
        assert_eq!(get_obj(src_node, &mut got_obj), S_OK);
        assert_eq!(got_obj, marker_obj);
        com_call_release(got_obj);
        com_call_release(marker_obj);

        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        assert_eq!(set_out_mt(src_node, 0, mt), S_OK);
        assert_eq!(set_in_mt(xform_node, 0, mt), S_OK);
        let mut got_mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_out_mt(src_node, 0, &mut got_mt), S_OK);
        assert_eq!(got_mt, mt);
        com_call_release(got_mt);
        assert_eq!(get_in_mt(xform_node, 0, &mut got_mt), S_OK);
        assert_eq!(got_mt, mt);
        com_call_release(got_mt);
        com_call_release(mt);

        assert_eq!(connect_out(src_node, 0, xform_node, 0), S_OK);
        assert_eq!(connect_out(xform_node, 0, out_node, 0), S_OK);
        assert_eq!(connect_out(out_node, 0, xform_node, 1), MF_E_INVALIDTYPE);
        assert_eq!(connect_out(xform_node, 1, src_node, 0), MF_E_INVALIDTYPE);
        assert_eq!(connect_out(xform_node, 0, xform_node, 0), E_INVALIDARG);

        let mut xform2: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_TRANSFORM_NODE, &mut xform2), S_OK);
        assert_eq!(connect_out(xform_node, 1, xform2, 0), S_OK);
        assert_eq!(connect_out(xform2, 0, xform_node, 1), E_INVALIDARG);
        assert_eq!(disconnect_out(xform_node, 1), S_OK);
        assert_eq!(disconnect_out(xform_node, 1), MF_E_NOT_FOUND);
        assert_eq!(com_call_release(xform2), 0);

        let mut down: *mut c_void = std::ptr::null_mut();
        let mut down_in = 99u32;
        assert_eq!(get_out(src_node, 0, &mut down, &mut down_in), S_OK);
        assert_eq!(down, xform_node);
        assert_eq!(down_in, 0);
        com_call_release(down);

        let mut up: *mut c_void = std::ptr::null_mut();
        let mut up_out = 99u32;
        assert_eq!(get_in(xform_node, 0, &mut up, &mut up_out), S_OK);
        assert_eq!(up, src_node);
        assert_eq!(up_out, 0);
        com_call_release(up);

        let (mut ic, mut oc) = (0u32, 0u32);
        assert_eq!(get_in_cnt(xform_node, &mut ic), S_OK);
        assert_eq!(get_out_cnt(src_node, &mut oc), S_OK);
        assert_eq!((ic, oc), (1, 1));

        let mut topo: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopology(&mut topo), S_OK);
        let t_get_id: unsafe extern "win64" fn(*mut c_void, *mut u64) -> HRESULT = vslot(topo, 33);
        let t_add: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vslot(topo, 34);
        let t_rem: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vslot(topo, 35);
        let t_cnt: unsafe extern "win64" fn(*mut c_void, *mut u16) -> HRESULT = vslot(topo, 36);
        let t_get: unsafe extern "win64" fn(*mut c_void, u16, *mut *mut c_void) -> HRESULT = vslot(topo, 37);
        let t_clone: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vslot(topo, 39);
        let t_by_id: unsafe extern "win64" fn(*mut c_void, u64, *mut *mut c_void) -> HRESULT = vslot(topo, 40);
        let t_srcs: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vslot(topo, 41);
        let t_outs: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vslot(topo, 42);

        let mut topo_id = 0u64;
        assert_eq!(t_get_id(topo, &mut topo_id), S_OK);
        assert_ne!(topo_id, 0);

        assert_eq!(t_add(topo, src_node), S_OK);
        assert_eq!(t_add(topo, src_node), E_INVALIDARG);
        assert_eq!(t_add(topo, xform_node), S_OK);
        assert_eq!(t_add(topo, out_node), S_OK);

        let mut w_cnt = 0u16;
        assert_eq!(t_cnt(topo, &mut w_cnt), S_OK);
        assert_eq!(w_cnt, 3);

        let mut got_n: *mut c_void = std::ptr::null_mut();
        assert_eq!(t_get(topo, 1, &mut got_n), S_OK);
        assert_eq!(got_n, xform_node);
        com_call_release(got_n);
        assert_eq!(t_get(topo, 3, &mut got_n), MF_E_INVALIDINDEX);

        assert_eq!(t_by_id(topo, id3, &mut got_n), S_OK);
        assert_eq!(got_n, out_node);
        com_call_release(got_n);
        assert_eq!(t_by_id(topo, 0xFFFF_FFFF, &mut got_n), MF_E_NOT_FOUND);

        let mut src_coll: *mut c_void = std::ptr::null_mut();
        let mut out_coll: *mut c_void = std::ptr::null_mut();
        assert_eq!(t_srcs(topo, &mut src_coll), S_OK);
        assert_eq!(t_outs(topo, &mut out_coll), S_OK);
        let mut coll_qi_chk: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(src_coll, &IID_IMFCollection, &mut coll_qi_chk), S_OK);
        com_call_release(coll_qi_chk);

        let c_cnt: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(src_coll, 3);
        let c_get: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(src_coll, 4);
        let mut sc = 0u32;
        assert_eq!(c_cnt(src_coll, &mut sc), S_OK);
        assert_eq!(sc, 1);
        let mut se: *mut c_void = std::ptr::null_mut();
        assert_eq!(c_get(src_coll, 0, &mut se), S_OK);
        assert_eq!(se, src_node);
        com_call_release(se);
        assert_eq!(c_cnt(out_coll, &mut sc), S_OK);
        assert_eq!(sc, 1);
        assert_eq!(c_get(out_coll, 0, &mut se), S_OK);
        assert_eq!(se, out_node);
        com_call_release(se);
        com_call_release(src_coll);
        com_call_release(out_coll);

        let mut topo2: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopology(&mut topo2), S_OK);
        assert_eq!(t_clone(topo2, topo), S_OK);
        assert_eq!(t_cnt(topo2, &mut w_cnt), S_OK);
        assert_eq!(w_cnt, 3);
        let mut cloned_src: *mut c_void = std::ptr::null_mut();
        assert_eq!(t_by_id(topo2, id1, &mut cloned_src), S_OK);
        assert_ne!(cloned_src, src_node);
        let mut cloned_down: *mut c_void = std::ptr::null_mut();
        let mut cloned_in = 0u32;
        assert_eq!(get_out(cloned_src, 0, &mut cloned_down, &mut cloned_in), S_OK);
        let mut cloned_down_id = 0u64;
        assert_eq!(get_id(cloned_down, &mut cloned_down_id), S_OK);
        assert_eq!(cloned_down_id, id2);
        com_call_release(cloned_down);
        com_call_release(cloned_src);

        assert_eq!(t_rem(topo, xform_node), S_OK);
        assert_eq!(t_cnt(topo, &mut w_cnt), S_OK);
        assert_eq!(w_cnt, 2);
        assert_eq!(get_out(src_node, 0, &mut down, &mut down_in), MF_E_NOT_FOUND);

        let mut direct_clone: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &mut direct_clone),
            S_OK
        );
        let node_clone: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT =
            vslot(direct_clone, 48);
        assert_eq!(node_clone(direct_clone, xform_node), MF_E_INVALIDTYPE);
        assert_eq!(node_clone(direct_clone, src_node), S_OK);
        let mut direct_clone_id = 0u64;
        assert_eq!(get_id(direct_clone, &mut direct_clone_id), S_OK);
        assert_eq!(direct_clone_id, id1, "IMFTopologyNode::CloneFrom must preserve source TOPOID");
        let mut direct_clone_obj: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_obj(direct_clone, &mut direct_clone_obj), S_OK);
        assert_eq!(direct_clone_obj, marker_obj);
        com_call_release(direct_clone_obj);
        let mut direct_clone_mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_out_mt(direct_clone, 0, &mut direct_clone_mt), S_OK);
        assert_eq!(direct_clone_mt, mt);
        com_call_release(direct_clone_mt);
        assert_eq!(com_call_release(direct_clone), 0);

        com_call_release(topo2);
        com_call_release(topo);
        com_call_release(out_node);
        com_call_release(xform_node);
        com_call_release(src_node);
    }
}

#[derive(Default)]
struct GrabberLog {
    clock_set: usize,
    started: usize,
    paused: usize,
    stopped: usize,
    restarted: usize,
    shutdown: usize,
    rates: Vec<(i64, f32)>,
    samples: Vec<(Guid, u32, i64, i64, Vec<u8>)>,
}

#[repr(C)]
struct TestGrabberCallback {
    vtbl: *const usize,
    refs: AtomicU32,
    log: Arc<(Mutex<GrabberLog>, Condvar)>,
}

unsafe extern "win64" fn gcb_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    let g = read_guid(riid).unwrap();
    if g == IID_IUnknown || g == IID_IMFClockStateSink || g == IID_IMFSampleGrabberSinkCallback {
        let cb = &*(this as *const TestGrabberCallback);
        cb.refs.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}
unsafe extern "win64" fn gcb_add_ref(this: usize) -> u32 {
    (&*(this as *const TestGrabberCallback))
        .refs
        .fetch_add(1, Ordering::Relaxed)
        + 1
}
unsafe extern "win64" fn gcb_release(this: usize) -> u32 {
    let cb = &*(this as *const TestGrabberCallback);
    let prev = cb.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut TestGrabberCallback));
        0
    } else {
        prev.saturating_sub(1)
    }
}
unsafe extern "win64" fn gcb_on_start(this: usize, _sys: i64, _off: i64) -> HRESULT {
    let cb = &*(this as *const TestGrabberCallback);
    cb.log.0.lock().unwrap().started += 1;
    cb.log.1.notify_all();
    S_OK
}
unsafe extern "win64" fn gcb_on_stop(this: usize, _sys: i64) -> HRESULT {
    let cb = &*(this as *const TestGrabberCallback);
    cb.log.0.lock().unwrap().stopped += 1;
    cb.log.1.notify_all();
    S_OK
}
unsafe extern "win64" fn gcb_on_pause(this: usize, _sys: i64) -> HRESULT {
    let cb = &*(this as *const TestGrabberCallback);
    cb.log.0.lock().unwrap().paused += 1;
    cb.log.1.notify_all();
    S_OK
}
unsafe extern "win64" fn gcb_on_restart(this: usize, _sys: i64) -> HRESULT {
    let cb = &*(this as *const TestGrabberCallback);
    cb.log.0.lock().unwrap().restarted += 1;
    cb.log.1.notify_all();
    S_OK
}
unsafe extern "win64" fn gcb_on_rate(this: usize, sys: i64, rate: f32) -> HRESULT {
    let cb = &*(this as *const TestGrabberCallback);
    cb.log.0.lock().unwrap().rates.push((sys, rate));
    cb.log.1.notify_all();
    S_OK
}
unsafe extern "win64" fn gcb_on_set_clock(this: usize, _clk: *mut c_void) -> HRESULT {
    let cb = &*(this as *const TestGrabberCallback);
    cb.log.0.lock().unwrap().clock_set += 1;
    cb.log.1.notify_all();
    S_OK
}
unsafe extern "win64" fn gcb_on_process(
    this: usize,
    major: *const Guid,
    flags: u32,
    time: i64,
    dur: i64,
    buf: *const u8,
    len: u32,
) -> HRESULT {
    let cb = &*(this as *const TestGrabberCallback);
    let g = read_guid(major).unwrap_or(Guid::ZERO);
    let data = if !buf.is_null() && len > 0 {
        std::slice::from_raw_parts(buf, len as usize).to_vec()
    } else {
        Vec::new()
    };
    cb.log.0.lock().unwrap().samples.push((g, flags, time, dur, data));
    cb.log.1.notify_all();
    S_OK
}
unsafe extern "win64" fn gcb_on_shutdown(this: usize) -> HRESULT {
    let cb = &*(this as *const TestGrabberCallback);
    cb.log.0.lock().unwrap().shutdown += 1;
    cb.log.1.notify_all();
    S_OK
}

fn make_grabber_callback() -> (*mut c_void, Arc<(Mutex<GrabberLog>, Condvar)>) {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    let vtbl = VTBL.get_or_init(|| {
        register_vtable([
            gcb_qi as *const () as usize,
            gcb_add_ref as *const () as usize,
            gcb_release as *const () as usize,
            gcb_on_start as *const () as usize,
            gcb_on_stop as *const () as usize,
            gcb_on_pause as *const () as usize,
            gcb_on_restart as *const () as usize,
            gcb_on_rate as *const () as usize,
            gcb_on_set_clock as *const () as usize,
            gcb_on_process as *const () as usize,
            gcb_on_shutdown as *const () as usize,
        ])
    });
    let log = Arc::new((Mutex::new(GrabberLog::default()), Condvar::new()));
    let ptr = Box::into_raw(Box::new(TestGrabberCallback {
        vtbl: vtbl.as_ptr(),
        refs: AtomicU32::new(1),
        log: Arc::clone(&log),
    })) as *mut c_void;
    (ptr, log)
}

unsafe fn make_sample_with_bytes(bytes: &[u8], flags: u32, time: i64, dur: i64) -> *mut c_void {
    let mut sample: *mut c_void = std::ptr::null_mut();
    let mut buf: *mut c_void = std::ptr::null_mut();
    assert_eq!(MFCreateSample(&mut sample), S_OK);
    assert_eq!(MFCreateMemoryBuffer(bytes.len().max(1) as u32, &mut buf), S_OK);
    let buf_lock: unsafe extern "win64" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32) -> HRESULT =
        vslot(buf, 3);
    let buf_unlock: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(buf, 4);
    let buf_set_len: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(buf, 6);
    let mut raw_ptr: *mut u8 = std::ptr::null_mut();
    assert_eq!(buf_lock(buf, &mut raw_ptr, std::ptr::null_mut(), std::ptr::null_mut()), S_OK);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), raw_ptr, bytes.len());
    assert_eq!(buf_unlock(buf), S_OK);
    assert_eq!(buf_set_len(buf, bytes.len() as u32), S_OK);
    assert_eq!(com_call_slot(sample, 34, flags as u64, 0, 0), S_OK);
    assert_eq!(com_call_slot(sample, 36, time as u64, 0, 0), S_OK);
    assert_eq!(com_call_slot(sample, 38, dur as u64, 0, 0), S_OK);
    assert_eq!(com_call_slot(sample, 42, buf as u64, 0, 0), S_OK);
    com_call_release(buf);
    sample
}

// ============================================================================
// Minimal real IMFMediaSource + IMFMediaStream for end-to-end session testing
// ============================================================================

#[repr(C)]
struct TestMediaStream {
    vtbl: *const usize,
    refs: AtomicU32,
    eq: usize,
    sd: usize,
    samples: Mutex<VecDeque<usize>>, // AddRef'd IMFSample*
    hold_requests: AtomicBool,
    requests: AtomicU32,
}

impl Drop for TestMediaStream {
    fn drop(&mut self) {
        for s in self.samples.get_mut().unwrap().drain(..) {
            unsafe { com_call_release(s as *mut c_void) };
        }
        unsafe {
            if self.sd != 0 {
                com_call_release(self.sd as *mut c_void);
            }
            if self.eq != 0 {
                com_call_release(self.eq as *mut c_void);
            }
        }
    }
}

unsafe extern "win64" fn tms_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    write_null_out(ppv);
    let g = read_guid(riid).unwrap();
    if g == IID_IUnknown || g == IID_IMFMediaEventGenerator || g == IID_IMFMediaStream {
        (&*(this as *const TestMediaStream)).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}
unsafe extern "win64" fn tms_add_ref(this: usize) -> u32 {
    (&*(this as *const TestMediaStream)).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn tms_release(this: usize) -> u32 {
    let s = &*(this as *const TestMediaStream);
    let prev = s.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut TestMediaStream));
        0
    } else {
        prev.saturating_sub(1)
    }
}
unsafe extern "win64" fn tms_get_ev(this: usize, f: u32, out: *mut *mut c_void) -> HRESULT {
    com_call_slot((&*(this as *const TestMediaStream)).eq as *mut c_void, 3, f as u64, out as u64, 0)
}
unsafe extern "win64" fn tms_begin_ev(this: usize, cb: *mut c_void, st: *mut c_void) -> HRESULT {
    com_call_slot((&*(this as *const TestMediaStream)).eq as *mut c_void, 4, cb as u64, st as u64, 0)
}
unsafe extern "win64" fn tms_end_ev(this: usize, ar: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    com_call_slot((&*(this as *const TestMediaStream)).eq as *mut c_void, 5, ar as u64, out as u64, 0)
}
unsafe extern "win64" fn tms_queue_ev(
    this: usize,
    met: u32,
    ext: *const Guid,
    hr: HRESULT,
    pv: *const u8,
) -> HRESULT {
    com_call_slot_raw(
        (&*(this as *const TestMediaStream)).eq as *mut c_void,
        7,
        &[met as u64, ext as u64, hr as u32 as u64, pv as u64],
    )
    .unwrap() as HRESULT
}
unsafe extern "win64" fn tms_get_source(_this: usize, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_FAIL
}
unsafe extern "win64" fn tms_get_sd(this: usize, out: *mut *mut c_void) -> HRESULT {
    let sd = (&*(this as *const TestMediaStream)).sd as *mut c_void;
    com_call_add_ref(sd);
    std::ptr::write_unaligned(out, sd);
    S_OK
}
unsafe extern "win64" fn tms_request_sample(this: usize, _token: *mut c_void) -> HRESULT {
    let s = &*(this as *const TestMediaStream);
    s.requests.fetch_add(1, Ordering::AcqRel);
    if s.hold_requests.load(Ordering::Acquire) {
        // Accept the request asynchronously without fulfilling it yet.
        return S_OK;
    }
    let next = s.samples.lock().unwrap().pop_front();
    if let Some(sample) = next {
        // QueueEventParamUnk (slot 8) with MEMediaSample
        let hr = com_call_slot_raw(
            s.eq as *mut c_void,
            8,
            &[ME_MEDIA_SAMPLE as u64, (&Guid::ZERO as *const Guid) as u64, S_OK as u32 as u64, sample as u64],
        )
        .unwrap() as HRESULT;
        com_call_release(sample as *mut c_void);
        hr
    } else {
        com_call_slot_raw(
            s.eq as *mut c_void,
            7,
            &[ME_END_OF_STREAM as u64, (&Guid::ZERO as *const Guid) as u64, S_OK as u32 as u64, 0],
        )
        .unwrap() as HRESULT
    }
}

#[repr(C)]
struct TestMediaSource {
    vtbl: *const usize,
    refs: AtomicU32,
    eq: usize,
    pd: usize,
    stream: usize,
    starts: AtomicU32,
    pauses: AtomicU32,
    stops: AtomicU32,
    pause_hr: AtomicU32,
    start_hr: AtomicU32,
}

impl Drop for TestMediaSource {
    fn drop(&mut self) {
        unsafe {
            if self.stream != 0 {
                com_call_release(self.stream as *mut c_void);
            }
            if self.pd != 0 {
                com_call_release(self.pd as *mut c_void);
            }
            if self.eq != 0 {
                com_call_release(self.eq as *mut c_void);
            }
        }
    }
}

unsafe extern "win64" fn tsrc_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    write_null_out(ppv);
    let g = read_guid(riid).unwrap();
    if g == IID_IUnknown || g == IID_IMFMediaEventGenerator || g == IID_IMFMediaSource {
        (&*(this as *const TestMediaSource)).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}
unsafe extern "win64" fn tsrc_add_ref(this: usize) -> u32 {
    (&*(this as *const TestMediaSource)).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn tsrc_release(this: usize) -> u32 {
    let s = &*(this as *const TestMediaSource);
    let prev = s.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut TestMediaSource));
        0
    } else {
        prev.saturating_sub(1)
    }
}
unsafe extern "win64" fn tsrc_get_ev(this: usize, f: u32, out: *mut *mut c_void) -> HRESULT {
    com_call_slot((&*(this as *const TestMediaSource)).eq as *mut c_void, 3, f as u64, out as u64, 0)
}
unsafe extern "win64" fn tsrc_begin_ev(this: usize, cb: *mut c_void, st: *mut c_void) -> HRESULT {
    com_call_slot((&*(this as *const TestMediaSource)).eq as *mut c_void, 4, cb as u64, st as u64, 0)
}
unsafe extern "win64" fn tsrc_end_ev(this: usize, ar: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    com_call_slot((&*(this as *const TestMediaSource)).eq as *mut c_void, 5, ar as u64, out as u64, 0)
}
unsafe extern "win64" fn tsrc_queue_ev(
    this: usize,
    met: u32,
    ext: *const Guid,
    hr: HRESULT,
    pv: *const u8,
) -> HRESULT {
    com_call_slot_raw(
        (&*(this as *const TestMediaSource)).eq as *mut c_void,
        7,
        &[met as u64, ext as u64, hr as u32 as u64, pv as u64],
    )
    .unwrap() as HRESULT
}
unsafe extern "win64" fn tsrc_get_chars(_this: usize, out: *mut u32) -> HRESULT {
    std::ptr::write_unaligned(out, 0x3);
    S_OK
}
unsafe extern "win64" fn tsrc_create_pd(this: usize, out: *mut *mut c_void) -> HRESULT {
    let pd = (&*(this as *const TestMediaSource)).pd as *mut c_void;
    com_call_add_ref(pd);
    std::ptr::write_unaligned(out, pd);
    S_OK
}
unsafe extern "win64" fn tsrc_start(
    this: usize,
    _pd: *mut c_void,
    _tf: *const Guid,
    _pos: *const u8,
) -> HRESULT {
    let s = &*(this as *const TestMediaSource);
    let configured_hr = s.start_hr.load(Ordering::Acquire) as HRESULT;
    if configured_hr < 0 {
        return configured_hr;
    }
    let n = s.starts.fetch_add(1, Ordering::AcqRel);
    let met = if n == 0 { ME_NEW_STREAM } else { ME_UPDATED_STREAM };
    com_call_slot_raw(
        s.eq as *mut c_void,
        8,
        &[met as u64, (&Guid::ZERO as *const Guid) as u64, S_OK as u32 as u64, s.stream as u64],
    )
    .unwrap() as HRESULT
}
unsafe extern "win64" fn tsrc_stop(this: usize) -> HRESULT {
    let s = &*(this as *const TestMediaSource);
    s.stops.fetch_add(1, Ordering::AcqRel);
    let _ = com_call_slot_raw(
        s.eq as *mut c_void,
        7,
        &[ME_SOURCE_STOPPED as u64, (&Guid::ZERO as *const Guid) as u64, S_OK as u32 as u64, 0],
    );
    S_OK
}
unsafe extern "win64" fn tsrc_pause(this: usize) -> HRESULT {
    let s = &*(this as *const TestMediaSource);
    s.pauses.fetch_add(1, Ordering::AcqRel);
    let configured_hr = s.pause_hr.load(Ordering::Acquire) as HRESULT;
    if configured_hr < 0 {
        return configured_hr;
    }
    let _ = com_call_slot_raw(
        s.eq as *mut c_void,
        7,
        &[ME_SOURCE_PAUSED as u64, (&Guid::ZERO as *const Guid) as u64, S_OK as u32 as u64, 0],
    );
    S_OK
}
unsafe extern "win64" fn tsrc_shutdown(this: usize) -> HRESULT {
    let s = &*(this as *const TestMediaSource);
    let _ = com_call_slot(s.eq as *mut c_void, 9, 0, 0, 0);
    S_OK
}

unsafe fn make_test_media_source(
    mt: *mut c_void,
    samples: Vec<*mut c_void>,
) -> (*mut c_void, *mut c_void, *mut c_void) {
    static STREAM_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    let svtbl = STREAM_VTBL.get_or_init(|| {
        register_vtable([
            tms_qi as *const () as usize,
            tms_add_ref as *const () as usize,
            tms_release as *const () as usize,
            tms_get_ev as *const () as usize,
            tms_begin_ev as *const () as usize,
            tms_end_ev as *const () as usize,
            tms_queue_ev as *const () as usize,
            tms_get_source as *const () as usize,
            tms_get_sd as *const () as usize,
            tms_request_sample as *const () as usize,
        ])
    });
    static SRC_VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    let src_vtbl = SRC_VTBL.get_or_init(|| {
        register_vtable([
            tsrc_qi as *const () as usize,
            tsrc_add_ref as *const () as usize,
            tsrc_release as *const () as usize,
            tsrc_get_ev as *const () as usize,
            tsrc_begin_ev as *const () as usize,
            tsrc_end_ev as *const () as usize,
            tsrc_queue_ev as *const () as usize,
            tsrc_get_chars as *const () as usize,
            tsrc_create_pd as *const () as usize,
            tsrc_start as *const () as usize,
            tsrc_stop as *const () as usize,
            tsrc_pause as *const () as usize,
            tsrc_shutdown as *const () as usize,
        ])
    });

    let mts = [mt];
    let mut sd: *mut c_void = std::ptr::null_mut();
    assert_eq!(MFCreateStreamDescriptor(0, 1, mts.as_ptr(), &mut sd), S_OK);
    let sds = [sd];
    let mut pd: *mut c_void = std::ptr::null_mut();
    assert_eq!(MFCreatePresentationDescriptor(1, sds.as_ptr(), &mut pd), S_OK);
    assert_eq!(com_call_slot(pd, 35, 0, 0, 0), S_OK); // SelectStream(0)

    let mut stream_eq: *mut c_void = std::ptr::null_mut();
    let mut src_eq: *mut c_void = std::ptr::null_mut();
    assert_eq!(MFCreateEventQueue(&mut stream_eq), S_OK);
    assert_eq!(MFCreateEventQueue(&mut src_eq), S_OK);

    com_call_add_ref(sd);
    let stream = Box::into_raw(Box::new(TestMediaStream {
        vtbl: svtbl.as_ptr(),
        refs: AtomicU32::new(1),
        eq: stream_eq as usize,
        sd: sd as usize,
        samples: Mutex::new(samples.into_iter().map(|p| p as usize).collect()),
        hold_requests: AtomicBool::new(false),
        requests: AtomicU32::new(0),
    })) as *mut c_void;

    com_call_add_ref(pd);
    let source = Box::into_raw(Box::new(TestMediaSource {
        vtbl: src_vtbl.as_ptr(),
        refs: AtomicU32::new(1),
        eq: src_eq as usize,
        pd: pd as usize,
        stream: stream as usize,
        starts: AtomicU32::new(0),
        pauses: AtomicU32::new(0),
        stops: AtomicU32::new(0),
        pause_hr: AtomicU32::new(S_OK as u32),
        start_hr: AtomicU32::new(S_OK as u32),
    })) as *mut c_void;

    (source, pd, sd)
}

#[test]
fn sample_grabber_sink_activate_and_media_session_end_to_end_pipeline() {
    unsafe {
        assert!(crate::lookup("mf.dll", "MFCreateSampleGrabberSinkActivate").is_some());
        assert!(crate::lookup("mf.dll", "MFCreateMediaSession").is_some());

        // 1. Build video media type & SampleGrabberSinkActivate.
        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let nv12_sub = guid("3231564e-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);
        assert_eq!(set_guid(mt, &MF_MT_SUBTYPE, &nv12_sub), S_OK);

        let (cb, log) = make_grabber_callback();
        let mut act: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateSampleGrabberSinkActivate(mt, cb, &mut act), S_OK);
        assert!(!act.is_null());

        let mut act_check: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(act, &IID_IMFActivate, &mut act_check), S_OK);
        com_call_release(act_check);

        // Activate IMFMediaSink and verify exact mfidl.h vtable slots (SetPresentationClock=9, GetPresentationClock=10).
        let activate_obj: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT =
            vslot(act, 33);
        let mut sink: *mut c_void = std::ptr::null_mut();
        assert_eq!(activate_obj(act, &IID_IMFMediaSink, &mut sink), S_OK);
        assert!(!sink.is_null());

        let get_chars: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(sink, 3);
        let add_ss: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void, *mut *mut c_void) -> HRESULT = vslot(sink, 4);
        let get_ss_cnt: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(sink, 6);
        let get_ss_idx: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(sink, 7);
        let get_ss_id: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(sink, 8);
        let set_clk: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vslot(sink, 9);
        let get_clk: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vslot(sink, 10);

        let mut chars = 0u32;
        assert_eq!(get_chars(sink, &mut chars), S_OK);
        // Default sample-grabber (MF_SAMPLEGRABBERSINK_IGNORE_CLOCK unset) reports
        // MEDIASINK_FIXED_STREAMS (0x1) without MEDIASINK_RATELESS (0x4) or
        // MEDIASINK_CLOCK_REQUIRED (0x8).
        assert_eq!(chars, 0x0000_0001);
        assert_eq!(chars & 0x0000_0008, 0);
        let mut dummy_ss: *mut c_void = std::ptr::null_mut();
        assert_eq!(add_ss(sink, 1, mt, &mut dummy_ss), MF_E_STREAMSINKS_FIXED);
        let mut ss_cnt = 0u32;
        assert_eq!(get_ss_cnt(sink, &mut ss_cnt), S_OK);
        assert_eq!(ss_cnt, 1);
        let mut no_clk: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_clk(sink, &mut no_clk), MF_E_NO_CLOCK);
        assert_eq!(get_ss_idx(sink, 1, &mut dummy_ss), MF_E_INVALIDINDEX);
        assert_eq!(get_ss_id(sink, 7, &mut dummy_ss), MF_E_INVALIDSTREAMNUMBER);

        // Stream sink PlaceMarker + MediaTypeHandler + GetMediaSink
        let mut stream: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_ss_idx(sink, 0, &mut stream), S_OK);
        let st_get_sink: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vslot(stream, 7);
        let st_get_id: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(stream, 8);
        let st_get_mth: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vslot(stream, 9);
        let st_marker: unsafe extern "win64" fn(*mut c_void, u32, *const u8, *const u8) -> HRESULT = vslot(stream, 11);
        let st_get_ev: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(stream, 3);

        let mut back_sink: *mut c_void = std::ptr::null_mut();
        assert_eq!(st_get_sink(stream, &mut back_sink), S_OK);
        assert_eq!(back_sink, sink);
        com_call_release(back_sink);
        let mut sid = 99u32;
        assert_eq!(st_get_id(stream, &mut sid), S_OK);
        assert_eq!(sid, 0);

        let mut mth: *mut c_void = std::ptr::null_mut();
        assert_eq!(st_get_mth(stream, &mut mth), S_OK);
        let mut maj = Guid::ZERO;
        assert_eq!(com_call_slot(mth, 8, (&mut maj as *mut Guid) as u64, 0, 0), S_OK);
        assert_eq!(maj, video_major);
        com_call_release(mth);

        assert_eq!(st_marker(stream, 0, std::ptr::null(), std::ptr::null()), S_OK);
        let mut mev: *mut c_void = std::ptr::null_mut();
        assert_eq!(st_get_ev(stream, MF_EVENT_FLAG_NO_WAIT, &mut mev), S_OK);
        let mut met = 0u32;
        assert_eq!(com_call_slot(mev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
        assert_eq!(met, ME_STREAM_SINK_MARKER);
        com_call_release(mev);
        com_call_release(stream);

        // 2. Create IMFMediaSession, verify IMFClock ABI slots (GetClockCharacteristics=3, GetCorrelatedTime=4),
        //    and verify SetPresentationClock(slot 9) / GetPresentationClock(slot 10) round-trip cleanly.
        let mut sess: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);

        let s_get_ev: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(sess, 3);
        let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(sess, 7);
        let s_clear: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 8);
        let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT = vslot(sess, 9);
        let s_pause: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 10);
        let s_stop: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 11);
        let s_close: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 12);
        let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);
        let s_get_clk: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vslot(sess, 14);
        let s_get_caps: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(sess, 15);
        let s_get_full: unsafe extern "win64" fn(*mut c_void, u32, u64, *mut *mut c_void) -> HRESULT = vslot(sess, 16);

        let mut clk: *mut c_void = std::ptr::null_mut();
        assert_eq!(s_get_clk(sess, &mut clk), S_OK);
        let clk_get_chars: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(clk, 3);
        let clk_get_corr: unsafe extern "win64" fn(*mut c_void, u32, *mut i64, *mut i64) -> HRESULT = vslot(clk, 4);
        let mut clk_chars = 0u32;
        assert_eq!(clk_get_chars(clk, &mut clk_chars), S_OK);
        // Verify literal Windows mfidl.h MFCLOCK_CHARACTERISTICS_FLAG_FREQUENCY_10MHZ (0x2).
        assert_eq!(clk_chars, 0x0000_0002);
        let (mut ct, mut st_t) = (-1i64, -1i64);
        assert_eq!(clk_get_corr(clk, 0, &mut ct, &mut st_t), S_OK);
        assert_eq!(ct, 0);
        assert!(st_t >= 0);

        // Verify IMFMediaSink::SetPresentationClock (slot 9) & GetPresentationClock (slot 10)
        assert_eq!(set_clk(sink, clk), S_OK);
        let mut got_sink_clk: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_clk(sink, &mut got_sink_clk), S_OK);
        assert_eq!(got_sink_clk, clk);
        com_call_release(got_sink_clk);
        assert_eq!(set_clk(sink, std::ptr::null_mut()), S_OK);
        com_call_release(clk);
        com_call_release(sink);

        // Verify IMFGetService returns MF_E_UNSUPPORTED_SERVICE honestly.
        let mut eg_chk: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(sess, &IID_IMFMediaEventGenerator, &mut eg_chk), S_OK);
        com_call_release(eg_chk);
        let mut svc_chk: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(sess, &IID_IMFGetService, &mut svc_chk), S_OK);
        let mut bogus_out: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            com_call_slot(
                svc_chk,
                3,
                (&Guid::ZERO as *const Guid) as u64,
                (&IID_IUnknown as *const Guid) as u64,
                (&mut bogus_out as *mut *mut c_void) as u64,
            ),
            MF_E_UNSUPPORTED_SERVICE
        );
        com_call_release(svc_chk);

        // 3. Honest failure checks:
        //    - Start without a resolved topology fails with MF_E_INVALIDREQUEST.
        //    - Sink-only topology (no source node) fails with MF_E_TOPO_UNSUPPORTED.
        //    - Topology with transform node fails with MF_E_TOPO_UNSUPPORTED.
        let pv_empty = [0u8; 24];
        assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), MF_E_INVALIDREQUEST);
        assert_eq!(s_pause(sess), MF_E_INVALID_STATE_TRANSITION);
        let mut full_t: *mut c_void = std::ptr::null_mut();
        assert_eq!(s_get_full(sess, MFSESSION_GETFULLTOPOLOGY_CURRENT, 0, &mut full_t), MF_E_INVALIDREQUEST);

        let mut bad_topo: *mut c_void = std::ptr::null_mut();
        let mut bad_out: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopology(&mut bad_topo), S_OK);
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut bad_out), S_OK);
        assert_eq!(com_call_slot(bad_out, 33, act as u64, 0, 0), S_OK);
        assert_eq!(com_call_slot(bad_topo, 34, bad_out as u64, 0, 0), S_OK);
        assert_eq!(s_set_topo(sess, 0, bad_topo), MF_E_TOPO_UNSUPPORTED);
        com_call_release(bad_out);
        com_call_release(bad_topo);

        let mut xform_topo: *mut c_void = std::ptr::null_mut();
        let mut xform_node: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopology(&mut xform_topo), S_OK);
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_TRANSFORM_NODE, &mut xform_node), S_OK);
        assert_eq!(com_call_slot(xform_topo, 34, xform_node as u64, 0, 0), S_OK);
        assert_eq!(s_set_topo(sess, 0, xform_topo), MF_E_TOPO_UNSUPPORTED);
        com_call_release(xform_node);
        com_call_release(xform_topo);

        // 4. Real end-to-end source -> sample grabber sink topology execution!
        let s1 = make_sample_with_bytes(&[0xDE, 0xAD, 0xBE, 0xEF], 0x1, 10_000, 333_333);
        let s2 = make_sample_with_bytes(&[0xCA, 0xFE, 0xBA, 0xBE], 0x2, 343_333, 333_333);
        let (media_source, pd, sd) = make_test_media_source(mt, vec![s1, s2]);

        let mut src_node: *mut c_void = std::ptr::null_mut();
        let mut out_node: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &mut src_node), S_OK);
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut out_node), S_OK);
        // SetUnknown (slot 27) on source node for MF_TOPONODE_SOURCE / PD / SD.
        assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_SOURCE as *const Guid) as u64, media_source as u64, 0), S_OK);
        assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_PRESENTATION_DESCRIPTOR as *const Guid) as u64, pd as u64, 0), S_OK);
        assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_STREAM_DESCRIPTOR as *const Guid) as u64, sd as u64, 0), S_OK);
        assert_eq!(com_call_slot(out_node, 33, act as u64, 0, 0), S_OK);
        assert_eq!(com_call_slot(src_node, 40, 0, out_node as u64, 0), S_OK); // ConnectOutput

        let mut topo: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopology(&mut topo), S_OK);
        assert_eq!(com_call_slot(topo, 34, src_node as u64, 0, 0), S_OK);
        assert_eq!(com_call_slot(topo, 34, out_node as u64, 0, 0), S_OK);
        let mut topo_id = 0u64;
        assert_eq!(com_call_slot(topo, 33, (&mut topo_id as *mut u64) as u64, 0, 0), S_OK);

        assert_eq!(s_set_topo(sess, 0, topo), S_OK);
        let mut caps = 0u32;
        assert_eq!(s_get_caps(sess, &mut caps), S_OK);
        // Verify exact Windows mfapi.h bits: MFSESSIONCAP_START (0x1) | MFSESSIONCAP_PAUSE (0x4).
        assert_eq!(caps, 0x0000_0001 | 0x0000_0004);
        assert_eq!(s_get_full(sess, MFSESSION_GETFULLTOPOLOGY_CURRENT, 0, &mut full_t), S_OK);
        assert_eq!(full_t, topo);
        com_call_release(full_t);
        assert_eq!(s_get_full(sess, 0, topo_id, &mut full_t), S_OK);
        assert_eq!(full_t, topo);
        com_call_release(full_t);

        let mut ev: *mut c_void = std::ptr::null_mut();
        // SetTopology emits MESessionTopologySet (101) with the topology value, then READY.
        assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), S_OK);
        assert_eq!(com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
        assert_eq!(met, ME_SESSION_TOPOLOGY_SET);
        let mut pv_val = [0u8; 24];
        assert_eq!(com_call_slot(ev, 36, pv_val.as_mut_ptr() as u64, 0, 0), S_OK);
        assert_eq!(std::ptr::read_unaligned(pv_val.as_ptr() as *const u16), 13u16); // VT_UNKNOWN
        assert_eq!(std::ptr::read_unaligned(pv_val.as_ptr().add(8) as *const *mut c_void), topo);
        let _ = crate::misc::ole32::PropVariantClear(pv_val.as_mut_ptr());
        com_call_release(ev);

        assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), S_OK);
        assert_eq!(com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
        assert_eq!(met, ME_SESSION_TOPOLOGY_STATUS);
        let mut topo_st = 0u32;
        assert_eq!(
            com_call_slot(ev, 7, (&MF_EVENT_TOPOLOGY_STATUS as *const Guid) as u64, (&mut topo_st as *mut u32) as u64, 0),
            S_OK
        );
        assert_eq!(topo_st, MF_TOPOSTATUS_READY);
        com_call_release(ev);

        // Start session: actually invokes TestMediaSource::Start and pumps BOTH samples into
        // TestGrabberCallback::OnProcessSample, then emits MF_TOPOSTATUS_ENDED + MESessionEnded!
        let mut pv_start = [0u8; 24];
        std::ptr::write_unaligned(pv_start.as_mut_ptr() as *mut u16, 20u16); // VT_I8
        std::ptr::write_unaligned(pv_start.as_mut_ptr().add(8) as *mut i64, 5_000_000);
        assert_eq!(s_start(sess, &Guid::ZERO, pv_start.as_ptr()), S_OK);

        // Wait for both real samples to be delivered to the grabber callback!
        {
            let (m, cv) = &*log;
            let mut g = m.lock().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while g.samples.len() < 2 {
                let rem = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "timed out waiting for session to pump real media samples");
                let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                g = ng;
            }
            assert_eq!(g.samples[0], (video_major, 0x1, 10_000, 333_333, vec![0xDE, 0xAD, 0xBE, 0xEF]));
            assert_eq!(g.samples[1], (video_major, 0x2, 343_333, 333_333, vec![0xCA, 0xFE, 0xBA, 0xBE]));
            assert_eq!(g.started, 1);
        }

        // Verify presentation clock running time >= 5_000_000 (100ns units).
        assert_eq!(s_get_clk(sess, &mut clk), S_OK);
        let mut pclk: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(clk, &IID_IMFPresentationClock, &mut pclk), S_OK);
        let mut cstate = 0u32;
        assert_eq!(com_call_slot(pclk, 6, 0, (&mut cstate as *mut u32) as u64, 0), S_OK);
        assert_eq!(cstate, 1);
        let mut ctime = 0i64;
        assert_eq!(com_call_slot(pclk, 10, (&mut ctime as *mut i64) as u64, 0, 0), S_OK);
        assert!(ctime >= 5_000_000);
        com_call_release(pclk);
        com_call_release(clk);

        // Drain STARTED_SOURCE, MESessionStarted, MF_TOPOSTATUS_ENDED, and MESessionEnded!
        let mut saw_started = false;
        let mut saw_ended = false;
        let mut saw_topo_ended = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !saw_ended && std::time::Instant::now() < deadline {
            if s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev) == S_OK {
                assert_eq!(com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
                if met == ME_SESSION_STARTED {
                    saw_started = true;
                } else if met == ME_SESSION_ENDED {
                    saw_ended = true;
                } else if met == ME_SESSION_TOPOLOGY_STATUS {
                    let mut ts = 0u32;
                    if com_call_slot(ev, 7, (&MF_EVENT_TOPOLOGY_STATUS as *const Guid) as u64, (&mut ts as *mut u32) as u64, 0) == S_OK
                        && ts == MF_TOPOSTATUS_ENDED
                    {
                        saw_topo_ended = true;
                    }
                }
                com_call_release(ev);
            } else {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        assert!(saw_started, "expected MESessionStarted");
        assert!(saw_topo_ended, "expected MF_TOPOSTATUS_ENDED");
        assert!(saw_ended, "expected MESessionEnded");

        // Pause -> Resume (OnClockRestart) -> Stop -> ClearTopologies -> Close -> Shutdown.
        assert_eq!(s_pause(sess), S_OK);
        assert_eq!(log.0.lock().unwrap().paused, 1);
        assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), S_OK);
        assert_eq!(com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
        assert_eq!(met, ME_SESSION_PAUSED);
        com_call_release(ev);

        assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);
        assert_eq!(log.0.lock().unwrap().restarted, 1);

        assert_eq!(s_stop(sess), S_OK);
        assert_eq!(log.0.lock().unwrap().stopped, 1);
        assert_eq!(s_clear(sess), S_OK);
        assert_eq!(s_close(sess), S_OK);
        assert_eq!(log.0.lock().unwrap().shutdown, 1);

        assert_eq!(s_shutdown(sess), S_OK);
        assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), MF_E_SHUTDOWN);
        assert_eq!(s_set_topo(sess, 0, topo), MF_E_SHUTDOWN);
        assert_eq!(s_get_clk(sess, &mut clk), MF_E_SHUTDOWN);

        // Verify IMFShutdown on SampleGrabberSink works via IMFActivate::ShutdownObject.
        let mut sd_iface: *mut c_void = std::ptr::null_mut();
        assert_eq!(activate_obj(act, &IID_IMFShutdown, &mut sd_iface), S_OK);
        com_call_release(sd_iface);
        assert_eq!(com_call_slot(act, 34, 0, 0, 0), S_OK);

        com_call_release(sess);
        com_call_release(topo);
        com_call_release(out_node);
        com_call_release(src_node);
        com_call_release(sd);
        com_call_release(pd);
        com_call_release(media_source);
        com_call_release(act);
        com_call_release(cb);
        com_call_release(mt);
    }
}

// ============================================================================
// Additional tests for Codex review fixes:
// 1. SampleGrabber buffer/Lock failure propagation (no callback on failure)
// 2. Queued presentation advance (`SetTopology(0, next)`)
// 3. Re-entrant `Stop` / `Pause` / `Close` from `OnProcessSample` (no deadlock)
// ============================================================================

#[repr(C)]
struct FailingLockBuffer {
    vtbl: *const usize,
    refs: AtomicU32,
    lock_hr: HRESULT,
}

unsafe extern "win64" fn flb_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    write_null_out(ppv);
    let iid_mf_buf = guid("045fa593-8799-42b8-bc8d-8968c6453507");
    let g = read_guid(riid).unwrap();
    if g == IID_IUnknown || g == iid_mf_buf {
        (&*(this as *const FailingLockBuffer)).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}
unsafe extern "win64" fn flb_add_ref(this: usize) -> u32 {
    (&*(this as *const FailingLockBuffer)).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn flb_release(this: usize) -> u32 {
    let b = &*(this as *const FailingLockBuffer);
    let prev = b.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut FailingLockBuffer));
        0
    } else {
        prev.saturating_sub(1)
    }
}
unsafe extern "win64" fn flb_lock(
    this: usize,
    _ppb: *mut *mut u8,
    _max: *mut u32,
    _cur: *mut u32,
) -> HRESULT {
    (&*(this as *const FailingLockBuffer)).lock_hr
}
unsafe extern "win64" fn flb_unlock(_this: usize) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn flb_get_cur(_this: usize, out: *mut u32) -> HRESULT {
    std::ptr::write_unaligned(out, 4);
    S_OK
}
unsafe extern "win64" fn flb_set_cur(_this: usize, _len: u32) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn flb_get_max(_this: usize, out: *mut u32) -> HRESULT {
    std::ptr::write_unaligned(out, 4);
    S_OK
}

fn make_failing_lock_buffer(lock_hr: HRESULT) -> *mut c_void {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    let vtbl = VTBL.get_or_init(|| {
        register_vtable([
            flb_qi as *const () as usize,
            flb_add_ref as *const () as usize,
            flb_release as *const () as usize,
            flb_lock as *const () as usize,
            flb_unlock as *const () as usize,
            flb_get_cur as *const () as usize,
            flb_set_cur as *const () as usize,
            flb_get_max as *const () as usize,
        ])
    });
    Box::into_raw(Box::new(FailingLockBuffer {
        vtbl: vtbl.as_ptr(),
        refs: AtomicU32::new(1),
        lock_hr,
    })) as *mut c_void
}

#[test]
fn sample_grabber_propagates_buffer_and_lock_failures_without_invoking_callback() {
    unsafe {
        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);

        let (cb, log) = make_grabber_callback();
        let mut act: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateSampleGrabberSinkActivate(mt, cb, &mut act), S_OK);

        let activate_obj: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT =
            vslot(act, 33);
        let mut sink: *mut c_void = std::ptr::null_mut();
        assert_eq!(activate_obj(act, &IID_IMFMediaSink, &mut sink), S_OK);
        let mut stream: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_slot(sink, 7, 0, (&mut stream as *mut *mut c_void) as u64, 0), S_OK);

        // 1. Sample with zero buffers: ConvertToContiguousBuffer fails -> ProcessSample returns
        //    failing HRESULT and does NOT invoke OnProcessSample.
        let mut empty_sample: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateSample(&mut empty_sample), S_OK);
        let hr1 = com_call_slot(stream, 10, empty_sample as u64, 0, 0);
        assert!(hr1 < 0, "expected failing HRESULT on empty sample, got 0x{:08x}", hr1 as u32);
        assert!(log.0.lock().unwrap().samples.is_empty());
        com_call_release(empty_sample);

        // 2. Sample whose IMFMediaBuffer::Lock fails with E_ACCESSDENIED (0x80070005):
        //    ProcessSample returns E_ACCESSDENIED and does NOT invoke OnProcessSample.
        const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as HRESULT;
        let mut bad_lock_sample: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateSample(&mut bad_lock_sample), S_OK);
        let bad_buf = make_failing_lock_buffer(E_ACCESSDENIED);
        assert_eq!(com_call_slot(bad_lock_sample, 42, bad_buf as u64, 0, 0), S_OK);
        let hr2 = com_call_slot(stream, 10, bad_lock_sample as u64, 0, 0);
        assert_eq!(hr2, E_ACCESSDENIED);
        assert!(log.0.lock().unwrap().samples.is_empty());
        com_call_release(bad_buf);
        com_call_release(bad_lock_sample);

        assert_eq!(com_call_slot(sink, 11, 0, 0, 0), S_OK);
        com_call_release(stream);
        com_call_release(sink);
        com_call_release(act);
        com_call_release(cb);
        com_call_release(mt);
    }
}

unsafe fn build_single_stream_topology(
    mt: *mut c_void,
    cb: *mut c_void,
    samples: Vec<*mut c_void>,
) -> (*mut c_void, *mut c_void, *mut c_void, *mut c_void, *mut c_void) {
    let mut act: *mut c_void = std::ptr::null_mut();
    assert_eq!(MFCreateSampleGrabberSinkActivate(mt, cb, &mut act), S_OK);
    let (source, pd, sd) = make_test_media_source(mt, samples);
    let mut src_node: *mut c_void = std::ptr::null_mut();
    let mut out_node: *mut c_void = std::ptr::null_mut();
    assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &mut src_node), S_OK);
    assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut out_node), S_OK);
    assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_SOURCE as *const Guid) as u64, source as u64, 0), S_OK);
    assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_PRESENTATION_DESCRIPTOR as *const Guid) as u64, pd as u64, 0), S_OK);
    assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_STREAM_DESCRIPTOR as *const Guid) as u64, sd as u64, 0), S_OK);
    assert_eq!(com_call_slot(out_node, 33, act as u64, 0, 0), S_OK);
    assert_eq!(com_call_slot(src_node, 40, 0, out_node as u64, 0), S_OK);
    let mut topo: *mut c_void = std::ptr::null_mut();
    assert_eq!(MFCreateTopology(&mut topo), S_OK);
    assert_eq!(com_call_slot(topo, 34, src_node as u64, 0, 0), S_OK);
    assert_eq!(com_call_slot(topo, 34, out_node as u64, 0, 0), S_OK);
    com_call_release(src_node);
    com_call_release(out_node);
    (topo, source, pd, sd, act)
}

#[test]
fn media_session_advances_queued_topologies_seamlessly() {
    unsafe {
        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);

        let (cb1, log1) = make_grabber_callback();
        let (cb2, log2) = make_grabber_callback();
        let (cb3, log3) = make_grabber_callback();

        let (topo1, src1, pd1, sd1, act1) = build_single_stream_topology(
            mt,
            cb1,
            vec![
                make_sample_with_bytes(&[1, 2], 0, 100, 100),
                make_sample_with_bytes(&[3, 4], 0, 200, 100),
            ],
        );
        let (topo2, src2, pd2, sd2, act2) = build_single_stream_topology(
            mt,
            cb2,
            vec![
                make_sample_with_bytes(&[5, 6], 0, 300, 100),
                make_sample_with_bytes(&[7, 8], 0, 400, 100),
            ],
        );
        let (topo3, src3, pd3, sd3, act3) = build_single_stream_topology(
            mt,
            cb3,
            vec![make_sample_with_bytes(&[9, 10], 0, 500, 100)],
        );

        let mut sess: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
        let s_get_ev: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(sess, 3);
        let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(sess, 7);
        let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT = vslot(sess, 9);
        let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);
        let s_get_full: unsafe extern "win64" fn(*mut c_void, u32, u64, *mut *mut c_void) -> HRESULT = vslot(sess, 16);

        // Set topo1 as current, then queue topo2 via SetTopology(0, topo2).
        assert_eq!(s_set_topo(sess, 0, topo1), S_OK);
        assert_eq!(s_set_topo(sess, 0, topo2), S_OK);

        // Current topology must still be topo1 before topo1 completes.
        let mut cur_t: *mut c_void = std::ptr::null_mut();
        assert_eq!(s_get_full(sess, MFSESSION_GETFULLTOPOLOGY_CURRENT, 0, &mut cur_t), S_OK);
        assert_eq!(cur_t, topo1);
        com_call_release(cur_t);

        // Drain MESessionTopologySet(topo1), MF_TOPOSTATUS_READY(topo1), and
        // MESessionTopologySet(topo2); topo2 must NOT have emitted MF_TOPOSTATUS_READY yet.
        let mut ev: *mut c_void = std::ptr::null_mut();
        let mut met = 0u32;
        for expected_met in [
            ME_SESSION_TOPOLOGY_SET,
            ME_SESSION_TOPOLOGY_STATUS,
            ME_SESSION_TOPOLOGY_SET,
        ] {
            assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), S_OK);
            assert_eq!(com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(met, expected_met);
            com_call_release(ev);
        }
        assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), crate::misc::mfplat::MF_E_NO_EVENTS_AVAILABLE);

        // Start playback: topo1 runs to completion, seamlessly promotes topo2, runs topo2,
        // and emits a single MESessionEnded after topo2 completes.
        let pv_empty = [0u8; 24];
        assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

        let mut events: Vec<(u32, u32)> = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !events.iter().any(|&(m, _)| m == ME_SESSION_ENDED)
            && std::time::Instant::now() < deadline
        {
            if s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev) == S_OK {
                let mut m = 0u32;
                let mut ts = 0u32;
                let _ = com_call_slot(ev, 33, (&mut m as *mut u32) as u64, 0, 0);
                if m == ME_SESSION_TOPOLOGY_STATUS {
                    let _ = com_call_slot(
                        ev,
                        7,
                        (&MF_EVENT_TOPOLOGY_STATUS as *const Guid) as u64,
                        (&mut ts as *mut u32) as u64,
                        0,
                    );
                }
                events.push((m, ts));
                com_call_release(ev);
            } else {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }

        assert_eq!(
            events,
            vec![
                (ME_SESSION_TOPOLOGY_STATUS, MF_TOPOSTATUS_STARTED_SOURCE),
                (ME_SESSION_STARTED, 0),
                (ME_SESSION_TOPOLOGY_STATUS, MF_TOPOSTATUS_ENDED),
                (ME_SESSION_TOPOLOGY_STATUS, MF_TOPOSTATUS_READY),
                (ME_SESSION_TOPOLOGY_STATUS, MF_TOPOSTATUS_STARTED_SOURCE),
                (ME_SESSION_TOPOLOGY_STATUS, MF_TOPOSTATUS_ENDED),
                (ME_SESSION_ENDED, 0),
            ]
        );

        {
            let g1 = log1.0.lock().unwrap();
            assert_eq!(g1.samples.len(), 2);
            assert_eq!(g1.samples[0].4, vec![1, 2]);
            assert_eq!(g1.samples[1].4, vec![3, 4]);
            assert_eq!(g1.shutdown, 1, "topo1 sink should shut down on transition to topo2");
        }
        {
            let g2 = log2.0.lock().unwrap();
            assert_eq!(g2.started, 1, "topo2 sink should receive OnClockStart");
            assert_eq!(g2.samples.len(), 2);
            assert_eq!(g2.samples[0].4, vec![5, 6]);
            assert_eq!(g2.samples[1].4, vec![7, 8]);
        }

        // Current topology is now topo2.
        assert_eq!(s_get_full(sess, MFSESSION_GETFULLTOPOLOGY_CURRENT, 0, &mut cur_t), S_OK);
        assert_eq!(cur_t, topo2);
        com_call_release(cur_t);

        // Post-end SetTopology(0, topo3) replaces the ended topo2 and plays on the next Start().
        assert_eq!(s_set_topo(sess, 0, topo3), S_OK);
        assert_eq!(s_get_full(sess, MFSESSION_GETFULLTOPOLOGY_CURRENT, 0, &mut cur_t), S_OK);
        assert_eq!(cur_t, topo3);
        com_call_release(cur_t);
        assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);
        {
            let (m, cv) = &*log3;
            let mut g3 = m.lock().unwrap();
            let dl = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while g3.samples.is_empty() {
                let rem = dl.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "timed out waiting for topo3 sample");
                let (ng, _) = cv.wait_timeout(g3, rem).unwrap();
                g3 = ng;
            }
            assert_eq!(g3.samples[0].4, vec![9, 10]);
        }

        assert_eq!(s_shutdown(sess), S_OK);
        com_call_release(sess);
        for p in [
            topo1, src1, pd1, sd1, act1, cb1,
            topo2, src2, pd2, sd2, act2, cb2,
            topo3, src3, pd3, sd3, act3, cb3,
            mt,
        ] {
            com_call_release(p);
        }
    }
}

#[repr(C)]
struct ReentrantGrabberCallback {
    vtbl: *const usize,
    refs: AtomicU32,
    session: Mutex<usize>,
    action: u32, // 1 = Stop, 2 = Pause, 3 = Close
    fired: AtomicU32,
    on_sample_active: AtomicU32,
    shutdown_during_sample: AtomicU32,
    samples_seen: AtomicU32,
}

unsafe extern "win64" fn rgcb_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    write_null_out(ppv);
    let g = read_guid(riid).unwrap();
    if g == IID_IUnknown || g == IID_IMFClockStateSink || g == IID_IMFSampleGrabberSinkCallback {
        (&*(this as *const ReentrantGrabberCallback)).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}
unsafe extern "win64" fn rgcb_add_ref(this: usize) -> u32 {
    (&*(this as *const ReentrantGrabberCallback)).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn rgcb_release(this: usize) -> u32 {
    let cb = &*(this as *const ReentrantGrabberCallback);
    let prev = cb.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut ReentrantGrabberCallback));
        0
    } else {
        prev.saturating_sub(1)
    }
}
unsafe extern "win64" fn rgcb_noop1(_this: usize, _a: i64) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn rgcb_noop2(_this: usize, _a: i64, _b: i64) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn rgcb_noop_rate(_this: usize, _a: i64, _r: f32) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn rgcb_noop_clk(_this: usize, _clk: *mut c_void) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn rgcb_on_process(
    this: usize,
    _major: *const Guid,
    _flags: u32,
    _time: i64,
    _dur: i64,
    _buf: *const u8,
    _len: u32,
) -> HRESULT {
    let cb = &*(this as *const ReentrantGrabberCallback);
    cb.on_sample_active.store(1, Ordering::SeqCst);
    cb.samples_seen.fetch_add(1, Ordering::SeqCst);
    if cb.fired.swap(1, Ordering::SeqCst) == 0 {
        let sess = *cb.session.lock().unwrap();
        if sess != 0 {
            let slot = match cb.action {
                1 => 11, // Stop
                2 => 10, // Pause
                3 => 12, // Close
                _ => 11,
            };
            let hr = com_call_slot(sess as *mut c_void, slot, 0, 0, 0);
            assert_eq!(hr, S_OK);
        }
    }
    cb.on_sample_active.store(0, Ordering::SeqCst);
    S_OK
}
unsafe extern "win64" fn rgcb_on_shutdown(this: usize) -> HRESULT {
    let cb = &*(this as *const ReentrantGrabberCallback);
    if cb.on_sample_active.load(Ordering::SeqCst) != 0 {
        cb.shutdown_during_sample.store(1, Ordering::SeqCst);
    }
    S_OK
}

fn make_reentrant_callback(action: u32) -> *mut ReentrantGrabberCallback {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    let vtbl = VTBL.get_or_init(|| {
        register_vtable([
            rgcb_qi as *const () as usize,
            rgcb_add_ref as *const () as usize,
            rgcb_release as *const () as usize,
            rgcb_noop2 as *const () as usize,
            rgcb_noop1 as *const () as usize,
            rgcb_noop1 as *const () as usize,
            rgcb_noop1 as *const () as usize,
            rgcb_noop_rate as *const () as usize,
            rgcb_noop_clk as *const () as usize,
            rgcb_on_process as *const () as usize,
            rgcb_on_shutdown as *const () as usize,
        ])
    });
    Box::into_raw(Box::new(ReentrantGrabberCallback {
        vtbl: vtbl.as_ptr(),
        refs: AtomicU32::new(1),
        session: Mutex::new(0),
        action,
        fired: AtomicU32::new(0),
        on_sample_active: AtomicU32::new(0),
        shutdown_during_sample: AtomicU32::new(0),
        samples_seen: AtomicU32::new(0),
    }))
}

unsafe fn wait_for_session_event(sess: *mut c_void, expected: u32) {
    let s_get_ev: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
        vslot(sess, 3);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        let mut ev: *mut c_void = std::ptr::null_mut();
        if s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev) == S_OK && !ev.is_null() {
            let mut met = 0u32;
            let _ = com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0);
            com_call_release(ev);
            if met == expected {
                return;
            }
        } else {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
    panic!("timed out waiting for MediaEventType {expected}");
}

#[test]
fn media_session_reentrant_stop_pause_close_from_on_process_sample_does_not_deadlock() {
    unsafe {
        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);
        let pv_empty = [0u8; 24];

        for (action, expected_ev, resume_after) in [
            (1u32, ME_SESSION_STOPPED, false),
            (2u32, ME_SESSION_PAUSED, true),
            (3u32, ME_SESSION_CLOSED, false),
        ] {
            let cb_raw = make_reentrant_callback(action);
            let cb = cb_raw as *mut c_void;
            let samples = vec![
                make_sample_with_bytes(&[1], 0, 10, 10),
                make_sample_with_bytes(&[2], 0, 20, 10),
                make_sample_with_bytes(&[3], 0, 30, 10),
            ];
            let (topo, src, pd, sd, act) = build_single_stream_topology(mt, cb, samples);

            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
            *(*cb_raw).session.lock().unwrap() = sess as usize;

            let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
                vslot(sess, 7);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT =
                vslot(sess, 9);
            let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

            assert_eq!(s_set_topo(sess, 0, topo), S_OK);
            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

            // Must emit MESessionStopped / MESessionPaused / MESessionClosed cleanly with no deadlock.
            wait_for_session_event(sess, expected_ev);
            assert_eq!((*cb_raw).samples_seen.load(Ordering::SeqCst), 1);
            assert_eq!(
                (*cb_raw).shutdown_during_sample.load(Ordering::SeqCst),
                0,
                "Close must defer sink shutdown until after OnProcessSample returns"
            );

            // For Pause, verify resuming drains the remaining 2 samples to MESessionEnded.
            if resume_after {
                assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);
                wait_for_session_event(sess, ME_SESSION_ENDED);
                assert_eq!((*cb_raw).samples_seen.load(Ordering::SeqCst), 3);
            }

            assert_eq!(s_shutdown(sess), S_OK);
            com_call_release(sess);
            for p in [topo, src, pd, sd, act, cb] {
                com_call_release(p);
            }
        }

        com_call_release(mt);
    }
}

unsafe fn build_topology_with_existing_activate(
    mt: *mut c_void,
    act: *mut c_void,
    samples: Vec<*mut c_void>,
) -> (*mut c_void, *mut c_void, *mut c_void, *mut c_void) {
    let (source, pd, sd) = make_test_media_source(mt, samples);
    let mut src_node: *mut c_void = std::ptr::null_mut();
    let mut out_node: *mut c_void = std::ptr::null_mut();
    assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &mut src_node), S_OK);
    assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut out_node), S_OK);
    assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_SOURCE as *const Guid) as u64, source as u64, 0), S_OK);
    assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_PRESENTATION_DESCRIPTOR as *const Guid) as u64, pd as u64, 0), S_OK);
    assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_STREAM_DESCRIPTOR as *const Guid) as u64, sd as u64, 0), S_OK);
    assert_eq!(com_call_slot(out_node, 33, act as u64, 0, 0), S_OK);
    assert_eq!(com_call_slot(src_node, 40, 0, out_node as u64, 0), S_OK);
    let mut topo: *mut c_void = std::ptr::null_mut();
    assert_eq!(MFCreateTopology(&mut topo), S_OK);
    assert_eq!(com_call_slot(topo, 34, src_node as u64, 0, 0), S_OK);
    assert_eq!(com_call_slot(topo, 34, out_node as u64, 0, 0), S_OK);
    com_call_release(src_node);
    com_call_release(out_node);
    (topo, source, pd, sd)
}

#[test]
fn media_session_preserves_shared_sink_across_queued_topologies() {
    unsafe {
        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);

        // One shared SampleGrabberSinkActivate reused across topo1, topo2, and cleared topo3!
        let (cb, log) = make_grabber_callback();
        let mut shared_act: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateSampleGrabberSinkActivate(mt, cb, &mut shared_act), S_OK);

        let (topo1, src1, pd1, sd1) = build_topology_with_existing_activate(
            mt,
            shared_act,
            vec![
                make_sample_with_bytes(&[0x11], 0, 10, 10),
                make_sample_with_bytes(&[0x22], 0, 20, 10),
            ],
        );
        let (topo2, src2, pd2, sd2) = build_topology_with_existing_activate(
            mt,
            shared_act,
            vec![
                make_sample_with_bytes(&[0x33], 0, 30, 10),
                make_sample_with_bytes(&[0x44], 0, 40, 10),
            ],
        );
        let (topo3, src3, pd3, sd3) = build_topology_with_existing_activate(
            mt,
            shared_act,
            vec![make_sample_with_bytes(&[0x55], 0, 50, 10)],
        );

        let mut sess: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
        let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
            vslot(sess, 7);
        let s_clear: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 8);
        let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT =
            vslot(sess, 9);
        let s_close: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 12);
        let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

        // Queue topo3 then clear it: must NOT shut down the shared sink used by topo1!
        assert_eq!(s_set_topo(sess, 0, topo1), S_OK);
        assert_eq!(s_set_topo(sess, 0, topo3), S_OK);
        assert_eq!(s_clear(sess), S_OK);
        assert_eq!(log.0.lock().unwrap().shutdown, 0);

        // Queue topo2 sharing the exact same sink activate and run both presentations to completion.
        assert_eq!(s_set_topo(sess, 0, topo2), S_OK);
        let pv_empty = [0u8; 24];
        assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);
        wait_for_session_event(sess, ME_SESSION_ENDED);

        {
            let g = log.0.lock().unwrap();
            assert_eq!(g.shutdown, 0, "shared sink must stay alive across promoted topology");
            let payloads: Vec<Vec<u8>> = g.samples.iter().map(|s| s.4.clone()).collect();
            assert_eq!(payloads, vec![vec![0x11], vec![0x22], vec![0x33], vec![0x44]]);
        }

        // Closing the session shuts down the shared sink once nothing references it anymore.
        assert_eq!(s_close(sess), S_OK);
        assert_eq!(log.0.lock().unwrap().shutdown, 1);

        assert_eq!(s_shutdown(sess), S_OK);
        com_call_release(sess);
        for p in [
            topo1, src1, pd1, sd1,
            topo2, src2, pd2, sd2,
            topo3, src3, pd3, sd3,
            shared_act, cb, mt,
        ] {
            com_call_release(p);
        }
    }
}

#[test]
fn media_session_propagates_source_pause_failure_without_faking_paused_state() {
    unsafe {
        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);
        let pv_empty = [0u8; 24];

        // 1. Off-pump Pause() when IMFMediaSource::Pause returns MF_E_INVALID_STATE_TRANSITION.
        {
            let (cb, log) = make_grabber_callback();
            let (topo, src, pd, sd, act) = build_single_stream_topology(
                mt,
                cb,
                vec![make_sample_with_bytes(&[0xAA], 0, 10, 10)],
            );
            (*(src as *const TestMediaSource))
                .pause_hr
                .store(MF_E_INVALID_STATE_TRANSITION as u32, Ordering::Release);

            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
            let s_get_ev: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
                vslot(sess, 3);
            let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
                vslot(sess, 7);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT =
                vslot(sess, 9);
            let s_pause: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 10);
            let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);
            let s_get_clk: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                vslot(sess, 14);

            assert_eq!(s_set_topo(sess, 0, topo), S_OK);
            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);
            wait_for_session_event(sess, ME_SESSION_ENDED);

            // Pause must propagate source failure and keep clock running without MESessionPaused.
            assert_eq!(s_pause(sess), MF_E_INVALID_STATE_TRANSITION);
            assert_eq!(log.0.lock().unwrap().paused, 0);
            let mut clk: *mut c_void = std::ptr::null_mut();
            assert_eq!(s_get_clk(sess, &mut clk), S_OK);
            let mut cstate = 0u32;
            assert_eq!(com_call_slot(clk, 6, 0, (&mut cstate as *mut u32) as u64, 0), S_OK);
            assert_eq!(cstate, 1, "clock must stay MFCLOCK_STATE_RUNNING after failed Pause");
            com_call_release(clk);

            let mut ev: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev),
                crate::misc::mfplat::MF_E_NO_EVENTS_AVAILABLE
            );

            assert_eq!(s_shutdown(sess), S_OK);
            com_call_release(sess);
            for p in [topo, src, pd, sd, act, cb] {
                com_call_release(p);
            }
        }

        // 2. Re-entrant Pause() inside OnProcessSample when source rejects Pause:
        //    Pause returns the failing HRESULT, pump stays alive, and all 3 samples still drain!
        {
            #[repr(C)]
            struct PauseFailCb {
                vtbl: *const usize,
                refs: AtomicU32,
                session: Mutex<usize>,
                pause_result: Mutex<Option<HRESULT>>,
                samples_seen: AtomicU32,
                paused_clk_cb: AtomicU32,
            }
            unsafe extern "win64" fn pfc_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
                write_null_out(ppv);
                let g = read_guid(riid).unwrap();
                if g == IID_IUnknown || g == IID_IMFClockStateSink || g == IID_IMFSampleGrabberSinkCallback {
                    (&*(this as *const PauseFailCb)).refs.fetch_add(1, Ordering::AcqRel);
                    std::ptr::write_unaligned(ppv, this as *mut c_void);
                    return S_OK;
                }
                E_NOINTERFACE
            }
            unsafe extern "win64" fn pfc_add_ref(this: usize) -> u32 {
                (&*(this as *const PauseFailCb)).refs.fetch_add(1, Ordering::AcqRel) + 1
            }
            unsafe extern "win64" fn pfc_release(this: usize) -> u32 {
                let c = &*(this as *const PauseFailCb);
                let prev = c.refs.fetch_sub(1, Ordering::Release);
                if prev == 1 {
                    std::sync::atomic::fence(Ordering::Acquire);
                    drop(Box::from_raw(this as *mut PauseFailCb));
                    0
                } else {
                    prev.saturating_sub(1)
                }
            }
            unsafe extern "win64" fn pfc_on_pause(this: usize, _t: i64) -> HRESULT {
                (&*(this as *const PauseFailCb)).paused_clk_cb.fetch_add(1, Ordering::SeqCst);
                S_OK
            }
            unsafe extern "win64" fn pfc_on_process(
                this: usize,
                _m: *const Guid,
                _f: u32,
                _t: i64,
                _d: i64,
                _b: *const u8,
                _l: u32,
            ) -> HRESULT {
                let c = &*(this as *const PauseFailCb);
                let n = c.samples_seen.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let sess = *c.session.lock().unwrap();
                    let hr = com_call_slot(sess as *mut c_void, 10, 0, 0, 0);
                    *c.pause_result.lock().unwrap() = Some(hr);
                }
                S_OK
            }
            unsafe extern "win64" fn pfc_on_shutdown(_this: usize) -> HRESULT {
                S_OK
            }
            static PFC_VTBL: OnceLock<[usize; 11]> = OnceLock::new();
            let vtbl = PFC_VTBL.get_or_init(|| {
                register_vtable([
                    pfc_qi as *const () as usize,
                    pfc_add_ref as *const () as usize,
                    pfc_release as *const () as usize,
                    rgcb_noop2 as *const () as usize,
                    rgcb_noop1 as *const () as usize,
                    pfc_on_pause as *const () as usize,
                    rgcb_noop1 as *const () as usize,
                    rgcb_noop_rate as *const () as usize,
                    rgcb_noop_clk as *const () as usize,
                    pfc_on_process as *const () as usize,
                    pfc_on_shutdown as *const () as usize,
                ])
            });
            let cb_raw = Box::into_raw(Box::new(PauseFailCb {
                vtbl: vtbl.as_ptr(),
                refs: AtomicU32::new(1),
                session: Mutex::new(0),
                pause_result: Mutex::new(None),
                samples_seen: AtomicU32::new(0),
                paused_clk_cb: AtomicU32::new(0),
            }));
            let cb = cb_raw as *mut c_void;

            let (topo, src, pd, sd, act) = build_single_stream_topology(
                mt,
                cb,
                vec![
                    make_sample_with_bytes(&[1], 0, 10, 10),
                    make_sample_with_bytes(&[2], 0, 20, 10),
                    make_sample_with_bytes(&[3], 0, 30, 10),
                ],
            );
            (*(src as *const TestMediaSource))
                .pause_hr
                .store(MF_E_INVALID_STATE_TRANSITION as u32, Ordering::Release);

            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
            *(*cb_raw).session.lock().unwrap() = sess as usize;

            let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
                vslot(sess, 7);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT =
                vslot(sess, 9);
            let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

            assert_eq!(s_set_topo(sess, 0, topo), S_OK);
            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

            // Playback must continue uninterrupted through all 3 samples and reach MESessionEnded!
            wait_for_session_event(sess, ME_SESSION_ENDED);
            assert_eq!(
                *(*cb_raw).pause_result.lock().unwrap(),
                Some(MF_E_INVALID_STATE_TRANSITION)
            );
            assert_eq!((*cb_raw).samples_seen.load(Ordering::SeqCst), 3);
            assert_eq!((*cb_raw).paused_clk_cb.load(Ordering::SeqCst), 0);

            assert_eq!(s_shutdown(sess), S_OK);
            com_call_release(sess);
            for p in [topo, src, pd, sd, act, cb] {
                com_call_release(p);
            }
        }

        com_call_release(mt);
    }
}

#[test]
fn media_session_immediate_topology_replacement_restarts_playback() {
    unsafe {
        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);
        let pv_empty = [0u8; 24];

        // 1. Off-pump SetTopology(MFSESSION_SETTOPOLOGY_IMMEDIATE, topo2) while topo1 is actively
        //    playing: stops topo1, emits MESessionTopologySet + READY for topo2, and immediately
        //    starts topo2 without requiring another Start() call.
        {
            #[repr(C)]
            struct GateCb {
                vtbl: *const usize,
                refs: AtomicU32,
                gate: Arc<(Mutex<(bool, bool)>, Condvar)>, // (saw_first, proceed)
                samples_seen: AtomicU32,
            }
            unsafe extern "win64" fn g_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
                write_null_out(ppv);
                let g = read_guid(riid).unwrap();
                if g == IID_IUnknown || g == IID_IMFClockStateSink || g == IID_IMFSampleGrabberSinkCallback {
                    (&*(this as *const GateCb)).refs.fetch_add(1, Ordering::AcqRel);
                    std::ptr::write_unaligned(ppv, this as *mut c_void);
                    return S_OK;
                }
                E_NOINTERFACE
            }
            unsafe extern "win64" fn g_add_ref(this: usize) -> u32 {
                (&*(this as *const GateCb)).refs.fetch_add(1, Ordering::AcqRel) + 1
            }
            unsafe extern "win64" fn g_release(this: usize) -> u32 {
                let c = &*(this as *const GateCb);
                let prev = c.refs.fetch_sub(1, Ordering::Release);
                if prev == 1 {
                    std::sync::atomic::fence(Ordering::Acquire);
                    drop(Box::from_raw(this as *mut GateCb));
                    0
                } else {
                    prev.saturating_sub(1)
                }
            }
            unsafe extern "win64" fn g_on_process(
                this: usize,
                _m: *const Guid,
                _f: u32,
                _t: i64,
                _d: i64,
                _b: *const u8,
                _l: u32,
            ) -> HRESULT {
                let c = &*(this as *const GateCb);
                let n = c.samples_seen.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let (m, cv) = &*c.gate;
                    let mut st = m.lock().unwrap();
                    st.0 = true;
                    cv.notify_all();
                    let dl = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    while !st.1 {
                        let rem = dl.saturating_duration_since(std::time::Instant::now());
                        if rem.is_zero() {
                            break;
                        }
                        let (ns, _) = cv.wait_timeout(st, rem).unwrap();
                        st = ns;
                    }
                }
                S_OK
            }
            unsafe extern "win64" fn g_on_shutdown(_this: usize) -> HRESULT {
                S_OK
            }
            static G_VTBL: OnceLock<[usize; 11]> = OnceLock::new();
            let vtbl = G_VTBL.get_or_init(|| {
                register_vtable([
                    g_qi as *const () as usize,
                    g_add_ref as *const () as usize,
                    g_release as *const () as usize,
                    rgcb_noop2 as *const () as usize,
                    rgcb_noop1 as *const () as usize,
                    rgcb_noop1 as *const () as usize,
                    rgcb_noop1 as *const () as usize,
                    rgcb_noop_rate as *const () as usize,
                    rgcb_noop_clk as *const () as usize,
                    g_on_process as *const () as usize,
                    g_on_shutdown as *const () as usize,
                ])
            });
            let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
            let cb1_raw = Box::into_raw(Box::new(GateCb {
                vtbl: vtbl.as_ptr(),
                refs: AtomicU32::new(1),
                gate: Arc::clone(&gate),
                samples_seen: AtomicU32::new(0),
            }));
            let cb1 = cb1_raw as *mut c_void;
            let (cb2, log2) = make_grabber_callback();

            let (topo1, src1, pd1, sd1, act1) = build_single_stream_topology(
                mt,
                cb1,
                vec![
                    make_sample_with_bytes(&[0xA1], 0, 10, 10),
                    make_sample_with_bytes(&[0xA2], 0, 20, 10),
                ],
            );
            let (topo2, src2, pd2, sd2, act2) = build_single_stream_topology(
                mt,
                cb2,
                vec![
                    make_sample_with_bytes(&[0xB1], 0, 30, 10),
                    make_sample_with_bytes(&[0xB2], 0, 40, 10),
                ],
            );

            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
            let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
                vslot(sess, 7);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT =
                vslot(sess, 9);
            let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

            assert_eq!(s_set_topo(sess, 0, topo1), S_OK);
            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

            // Wait until topo1 is parked mid-playback inside OnProcessSample(sample 1), then
            // unblock the gate asynchronously after 15ms so SetTopology(IMMEDIATE, topo2) is
            // guaranteed to run while topo1 is still actively playing!
            {
                let (m, cv) = &*gate;
                let mut st = m.lock().unwrap();
                let dl = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while !st.0 {
                    let rem = dl.saturating_duration_since(std::time::Instant::now());
                    assert!(!rem.is_zero(), "timed out waiting for topo1 sample 1");
                    let (ns, _) = cv.wait_timeout(st, rem).unwrap();
                    st = ns;
                }
            }
            let gate_unblock = Arc::clone(&gate);
            let unblocker = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(15));
                let (m, cv) = &*gate_unblock;
                m.lock().unwrap().1 = true;
                cv.notify_all();
            });

            assert_eq!(s_set_topo(sess, MFSESSION_SETTOPOLOGY_IMMEDIATE, topo2), S_OK);
            unblocker.join().unwrap();
            // Do NOT call s_start again — topo2 must run automatically to MESessionEnded!
            wait_for_session_event(sess, ME_SESSION_ENDED);
            assert_eq!(
                (*cb1_raw).samples_seen.load(Ordering::SeqCst),
                1,
                "topo1 should have been interrupted after sample 1"
            );

            {
                let g2 = log2.0.lock().unwrap();
                let payloads: Vec<Vec<u8>> = g2.samples.iter().map(|s| s.4.clone()).collect();
                assert_eq!(payloads, vec![vec![0xB1], vec![0xB2]]);
                assert_eq!(g2.started, 1);
            }

            assert_eq!(s_shutdown(sess), S_OK);
            com_call_release(sess);
            for p in [
                topo1, src1, pd1, sd1, act1, cb1,
                topo2, src2, pd2, sd2, act2, cb2,
            ] {
                com_call_release(p);
            }
        }

        // 2. Re-entrant SetTopology(MFSESSION_SETTOPOLOGY_IMMEDIATE, topo2) from INSIDE topo1's
        //    OnProcessSample callback: defers cleanly without deadlock and restarts topo2!
        {
            #[repr(C)]
            struct SwapCb {
                vtbl: *const usize,
                refs: AtomicU32,
                session: Mutex<usize>,
                next_topo: Mutex<usize>,
                fired: AtomicU32,
                samples_seen: AtomicU32,
            }
            unsafe extern "win64" fn sw_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
                write_null_out(ppv);
                let g = read_guid(riid).unwrap();
                if g == IID_IUnknown || g == IID_IMFClockStateSink || g == IID_IMFSampleGrabberSinkCallback {
                    (&*(this as *const SwapCb)).refs.fetch_add(1, Ordering::AcqRel);
                    std::ptr::write_unaligned(ppv, this as *mut c_void);
                    return S_OK;
                }
                E_NOINTERFACE
            }
            unsafe extern "win64" fn sw_add_ref(this: usize) -> u32 {
                (&*(this as *const SwapCb)).refs.fetch_add(1, Ordering::AcqRel) + 1
            }
            unsafe extern "win64" fn sw_release(this: usize) -> u32 {
                let c = &*(this as *const SwapCb);
                let prev = c.refs.fetch_sub(1, Ordering::Release);
                if prev == 1 {
                    std::sync::atomic::fence(Ordering::Acquire);
                    drop(Box::from_raw(this as *mut SwapCb));
                    0
                } else {
                    prev.saturating_sub(1)
                }
            }
            unsafe extern "win64" fn sw_on_process(
                this: usize,
                _m: *const Guid,
                _f: u32,
                _t: i64,
                _d: i64,
                _b: *const u8,
                _l: u32,
            ) -> HRESULT {
                let c = &*(this as *const SwapCb);
                c.samples_seen.fetch_add(1, Ordering::SeqCst);
                if c.fired.swap(1, Ordering::SeqCst) == 0 {
                    let sess = *c.session.lock().unwrap();
                    let next = *c.next_topo.lock().unwrap();
                    let hr = com_call_slot(
                        sess as *mut c_void,
                        7, // SetTopology
                        MFSESSION_SETTOPOLOGY_IMMEDIATE as u64,
                        next as u64,
                        0,
                    );
                    assert_eq!(hr, S_OK);
                }
                S_OK
            }
            unsafe extern "win64" fn sw_on_shutdown(_this: usize) -> HRESULT {
                S_OK
            }
            static SW_VTBL: OnceLock<[usize; 11]> = OnceLock::new();
            let vtbl = SW_VTBL.get_or_init(|| {
                register_vtable([
                    sw_qi as *const () as usize,
                    sw_add_ref as *const () as usize,
                    sw_release as *const () as usize,
                    rgcb_noop2 as *const () as usize,
                    rgcb_noop1 as *const () as usize,
                    rgcb_noop1 as *const () as usize,
                    rgcb_noop1 as *const () as usize,
                    rgcb_noop_rate as *const () as usize,
                    rgcb_noop_clk as *const () as usize,
                    sw_on_process as *const () as usize,
                    sw_on_shutdown as *const () as usize,
                ])
            });
            let cb1_raw = Box::into_raw(Box::new(SwapCb {
                vtbl: vtbl.as_ptr(),
                refs: AtomicU32::new(1),
                session: Mutex::new(0),
                next_topo: Mutex::new(0),
                fired: AtomicU32::new(0),
                samples_seen: AtomicU32::new(0),
            }));
            let cb1 = cb1_raw as *mut c_void;
            let (cb2, log2) = make_grabber_callback();

            let (topo1, src1, pd1, sd1, act1) = build_single_stream_topology(
                mt,
                cb1,
                vec![
                    make_sample_with_bytes(&[0xC1], 0, 10, 10),
                    make_sample_with_bytes(&[0xC2], 0, 20, 10),
                    make_sample_with_bytes(&[0xC3], 0, 30, 10),
                ],
            );
            let (topo2, src2, pd2, sd2, act2) = build_single_stream_topology(
                mt,
                cb2,
                vec![
                    make_sample_with_bytes(&[0xD1], 0, 40, 10),
                    make_sample_with_bytes(&[0xD2], 0, 50, 10),
                ],
            );

            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
            *(*cb1_raw).session.lock().unwrap() = sess as usize;
            *(*cb1_raw).next_topo.lock().unwrap() = topo2 as usize;

            let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
                vslot(sess, 7);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT =
                vslot(sess, 9);
            let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

            assert_eq!(s_set_topo(sess, 0, topo1), S_OK);
            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

            // topo1 swaps to topo2 inside sample 1; topo2 runs automatically to MESessionEnded!
            wait_for_session_event(sess, ME_SESSION_ENDED);
            assert_eq!((*cb1_raw).samples_seen.load(Ordering::SeqCst), 1);
            {
                let g2 = log2.0.lock().unwrap();
                let payloads: Vec<Vec<u8>> = g2.samples.iter().map(|s| s.4.clone()).collect();
                assert_eq!(payloads, vec![vec![0xD1], vec![0xD2]]);
                assert_eq!(g2.started, 1);
            }

            assert_eq!(s_shutdown(sess), S_OK);
            com_call_release(sess);
            for p in [
                topo1, src1, pd1, sd1, act1, cb1,
                topo2, src2, pd2, sd2, act2, cb2,
            ] {
                com_call_release(p);
            }
        }

        com_call_release(mt);
    }
}

#[test]
fn presentation_clock_honors_installed_time_source_and_validates_contract() {
    unsafe {
        #[derive(Default)]
        struct TsState {
            chars: u32,
            clock_state: u32,
            time_100ns: i64,
            sys_100ns: i64,
            continuity_key: u32,
            starts: Vec<i64>,
            stops: usize,
            pauses: usize,
            restarts: usize,
            start_hr: HRESULT,
            supports_sink: bool,
        }

        #[repr(C)]
        struct TestTimeSource {
            vtbl_ts: *const usize,   // offset 0: IMFPresentationTimeSource
            vtbl_sink: *const usize, // offset 8: IMFClockStateSink
            refs: AtomicU32,
            st: Mutex<TsState>,
        }
        const TS_SINK_OFF: usize = std::mem::offset_of!(TestTimeSource, vtbl_sink);

        unsafe fn ts_qi_inner(
            obj: &TestTimeSource,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            write_null_out(ppv);
            let g = read_guid(riid).unwrap();
            let base = obj as *const TestTimeSource as usize;
            if g == IID_IUnknown || g == IID_IMFClock || g == IID_IMFPresentationTimeSource {
                obj.refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, base as *mut c_void);
                return S_OK;
            }
            if g == IID_IMFClockStateSink && obj.st.lock().unwrap().supports_sink {
                obj.refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, (base + TS_SINK_OFF) as *mut c_void);
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe fn ts_rel_inner(base: *mut TestTimeSource) -> u32 {
            let prev = (*base).refs.fetch_sub(1, Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(base));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn ts_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            ts_qi_inner(&*(this as *const TestTimeSource), riid, ppv)
        }
        unsafe extern "win64" fn ts_add_ref(this: usize) -> u32 {
            (&*(this as *const TestTimeSource)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn ts_release(this: usize) -> u32 {
            ts_rel_inner(this as *mut TestTimeSource)
        }
        unsafe extern "win64" fn ts_get_chars(this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, (&*(this as *const TestTimeSource)).st.lock().unwrap().chars);
            S_OK
        }
        unsafe extern "win64" fn ts_get_corr(
            this: usize,
            _res: u32,
            pt: *mut i64,
            ps: *mut i64,
        ) -> HRESULT {
            let g = (&*(this as *const TestTimeSource)).st.lock().unwrap();
            std::ptr::write_unaligned(pt, g.time_100ns);
            std::ptr::write_unaligned(ps, g.sys_100ns);
            S_OK
        }
        unsafe extern "win64" fn ts_get_cont(this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(
                out,
                (&*(this as *const TestTimeSource)).st.lock().unwrap().continuity_key,
            );
            S_OK
        }
        unsafe extern "win64" fn ts_get_state(this: usize, _res: u32, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(
                out,
                (&*(this as *const TestTimeSource)).st.lock().unwrap().clock_state,
            );
            S_OK
        }
        unsafe extern "win64" fn ts_get_props(_this: usize, out: *mut u8) -> HRESULT {
            std::ptr::write_bytes(out, 0, 48);
            std::ptr::write_unaligned(out.add(32) as *mut u64, 10_000_000);
            S_OK
        }
        unsafe extern "win64" fn ts_get_underlying(_this: usize, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            crate::misc::mfplat::MF_E_NO_CLOCK
        }

        unsafe extern "win64" fn tss_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            ts_qi_inner(&*((this - TS_SINK_OFF) as *const TestTimeSource), riid, ppv)
        }
        unsafe extern "win64" fn tss_add_ref(this: usize) -> u32 {
            (&*((this - TS_SINK_OFF) as *const TestTimeSource))
                .refs
                .fetch_add(1, Ordering::AcqRel)
                + 1
        }
        unsafe extern "win64" fn tss_release(this: usize) -> u32 {
            ts_rel_inner((this - TS_SINK_OFF) as *mut TestTimeSource)
        }
        unsafe extern "win64" fn tss_on_start(this: usize, _sys: i64, off: i64) -> HRESULT {
            let mut g = (&*((this - TS_SINK_OFF) as *const TestTimeSource)).st.lock().unwrap();
            if g.start_hr < 0 {
                return g.start_hr;
            }
            g.starts.push(off);
            g.clock_state = 1; // RUNNING
            g.time_100ns = off;
            S_OK
        }
        unsafe extern "win64" fn tss_on_stop(this: usize, _sys: i64) -> HRESULT {
            let mut g = (&*((this - TS_SINK_OFF) as *const TestTimeSource)).st.lock().unwrap();
            g.stops += 1;
            g.clock_state = 2; // STOPPED
            g.time_100ns = 0;
            S_OK
        }
        unsafe extern "win64" fn tss_on_pause(this: usize, _sys: i64) -> HRESULT {
            let mut g = (&*((this - TS_SINK_OFF) as *const TestTimeSource)).st.lock().unwrap();
            g.pauses += 1;
            g.clock_state = 3; // PAUSED
            S_OK
        }
        unsafe extern "win64" fn tss_on_restart(this: usize, _sys: i64) -> HRESULT {
            let mut g = (&*((this - TS_SINK_OFF) as *const TestTimeSource)).st.lock().unwrap();
            g.restarts += 1;
            g.clock_state = 1; // RUNNING
            S_OK
        }
        unsafe extern "win64" fn tss_on_rate(_this: usize, _sys: i64, _rate: f32) -> HRESULT {
            S_OK
        }

        static TS_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
        static TSS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        let vtbl_ts = TS_VTBL.get_or_init(|| {
            register_vtable([
                ts_qi as *const () as usize,
                ts_add_ref as *const () as usize,
                ts_release as *const () as usize,
                ts_get_chars as *const () as usize,
                ts_get_corr as *const () as usize,
                ts_get_cont as *const () as usize,
                ts_get_state as *const () as usize,
                ts_get_props as *const () as usize,
                ts_get_underlying as *const () as usize,
            ])
        });
        let vtbl_sink = TSS_VTBL.get_or_init(|| {
            register_vtable([
                tss_qi as *const () as usize,
                tss_add_ref as *const () as usize,
                tss_release as *const () as usize,
                tss_on_start as *const () as usize,
                tss_on_stop as *const () as usize,
                tss_on_pause as *const () as usize,
                tss_on_restart as *const () as usize,
                tss_on_rate as *const () as usize,
            ])
        });

        let make_ts = |chars: u32, supports_sink: bool| -> *mut TestTimeSource {
            Box::into_raw(Box::new(TestTimeSource {
                vtbl_ts: vtbl_ts.as_ptr(),
                vtbl_sink: vtbl_sink.as_ptr(),
                refs: AtomicU32::new(1),
                st: Mutex::new(TsState {
                    chars,
                    clock_state: 2,
                    time_100ns: 0,
                    sys_100ns: 777_000,
                    continuity_key: 42,
                    starts: Vec::new(),
                    stops: 0,
                    pauses: 0,
                    restarts: 0,
                    start_hr: S_OK,
                    supports_sink,
                }),
            }))
        };

        let mut sess: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
        let mut clk: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_slot(sess, 14, (&mut clk as *mut *mut c_void) as u64, 0, 0), S_OK);

        let set_ts: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vslot(clk, 8);
        let get_ts: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vslot(clk, 9);
        let get_time: unsafe extern "win64" fn(*mut c_void, *mut i64) -> HRESULT = vslot(clk, 10);
        let add_sink: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vslot(clk, 11);
        let start_clk: unsafe extern "win64" fn(*mut c_void, i64) -> HRESULT = vslot(clk, 13);
        let stop_clk: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(clk, 14);
        let pause_clk: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(clk, 15);

        // 1. Reject time sources missing IMFClockStateSink (E_NOINTERFACE) or missing the
        //    documented 10 MHz bit (MFCLOCK_CHARACTERISTICS_FLAG_FREQUENCY_10MHZ = 0x2).
        let no_sink_ts = make_ts(0x2, false);
        assert_eq!(set_ts(clk, no_sink_ts as *mut c_void), E_NOINTERFACE);
        com_call_release(no_sink_ts as *mut c_void);

        let non_simple_ts = make_ts(0x1, true);
        assert_eq!(set_ts(clk, non_simple_ts as *mut c_void), MF_E_CLOCK_NOT_SIMPLE);
        com_call_release(non_simple_ts as *mut c_void);

        // 2. Install a compliant multi-interface time source and verify clock queries & transitions
        //    are driven by the time source rather than local Instant.
        let good_ts = make_ts(0x2, true);
        assert_eq!(set_ts(clk, good_ts as *mut c_void), S_OK);
        let mut got_ts: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_ts(clk, &mut got_ts), S_OK);
        assert_eq!(got_ts, good_ts as *mut c_void);
        com_call_release(got_ts);

        let (cb, log) = make_grabber_callback();
        assert_eq!(add_sink(clk, cb), S_OK);

        // Start -> time source OnClockStart receives 123_000 and drives GetTime / GetCorrelatedTime.
        assert_eq!(start_clk(clk, 123_000), S_OK);
        assert_eq!((*good_ts).st.lock().unwrap().starts, vec![123_000]);
        assert_eq!(log.0.lock().unwrap().started, 1);

        (*good_ts).st.lock().unwrap().time_100ns = 9_876_543;
        let mut t = 0i64;
        assert_eq!(get_time(clk, &mut t), S_OK);
        assert_eq!(t, 9_876_543);
        let (mut ct, mut st_t) = (0i64, 0i64);
        assert_eq!(
            com_call_slot(clk, 4, 0, (&mut ct as *mut i64) as u64, (&mut st_t as *mut i64) as u64),
            S_OK
        );
        assert_eq!((ct, st_t), (9_876_543, 777_000));
        let mut cont_key = 0u32;
        assert_eq!(com_call_slot(clk, 5, (&mut cont_key as *mut u32) as u64, 0, 0), S_OK);
        assert_eq!(cont_key, 42);
        let mut cstate = 0u32;
        assert_eq!(com_call_slot(clk, 6, 0, (&mut cstate as *mut u32) as u64, 0), S_OK);
        assert_eq!(cstate, 1);

        // Start(PRESENTATION_CURRENT_POSITION) while already running preserves live time source
        // position instead of rewinding to the initial Start offset.
        assert_eq!(start_clk(clk, PRESENTATION_CURRENT_POSITION), S_OK);
        assert_eq!((*good_ts).st.lock().unwrap().starts, vec![123_000, 9_876_543]);

        // Pause -> Resume (OnClockRestart) -> Stop notify the time source's IMFClockStateSink.
        assert_eq!(pause_clk(clk), S_OK);
        assert_eq!((*good_ts).st.lock().unwrap().pauses, 1);
        assert_eq!(start_clk(clk, PRESENTATION_CURRENT_POSITION), S_OK);
        assert_eq!((*good_ts).st.lock().unwrap().restarts, 1);
        assert_eq!(stop_clk(clk), S_OK);
        assert_eq!((*good_ts).st.lock().unwrap().stops, 1);

        // Propagate time-source OnClockStart error without notifying downstream sinks.
        (*good_ts).st.lock().unwrap().start_hr = E_FAIL;
        let prev_started = log.0.lock().unwrap().started;
        assert_eq!(start_clk(clk, 500), E_FAIL);
        assert_eq!(log.0.lock().unwrap().started, prev_started);

        // Detach time source via SetTimeSource(NULL) cleanly and verify internal clock also
        // preserves elapsed time on Start(PRESENTATION_CURRENT_POSITION) while running.
        assert_eq!(set_ts(clk, std::ptr::null_mut()), S_OK);
        assert_eq!(get_ts(clk, &mut got_ts), MF_E_CLOCK_NO_TIME_SOURCE);
        assert_eq!(start_clk(clk, 0), S_OK);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut before_restart = 0i64;
        assert_eq!(get_time(clk, &mut before_restart), S_OK);
        assert!(before_restart >= 150_000, "expected >=15ms elapsed, got {before_restart}");
        assert_eq!(start_clk(clk, PRESENTATION_CURRENT_POSITION), S_OK);
        let mut after_restart = 0i64;
        assert_eq!(get_time(clk, &mut after_restart), S_OK);
        assert!(
            after_restart >= before_restart,
            "Start(PRESENTATION_CURRENT_POSITION) while running must not rewind clock: before={before_restart}, after={after_restart}"
        );
        assert_eq!(stop_clk(clk), S_OK);

        com_call_release(good_ts as *mut c_void);
        com_call_release(cb);
        com_call_release(clk);
        assert_eq!(com_call_slot(sess, 13, 0, 0, 0), S_OK);
        com_call_release(sess);
    }
}

#[test]
fn sample_grabber_on_clock_set_rate_bridges_f32_both_directions() {
    use super::sample_grabber::cs_on_clock_set_rate;

    unsafe {
        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);

        let (cb, log) = make_grabber_callback();
        let mut act: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateSampleGrabberSinkActivate(mt, cb, &mut act), S_OK);
        let activate_obj: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT =
            vslot(act, 33);
        let mut sink: *mut c_void = std::ptr::null_mut();
        assert_eq!(activate_obj(act, &IID_IMFMediaSink, &mut sink), S_OK);

        let mut clock_sink: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(sink, &IID_IMFClockStateSink, &mut clock_sink), S_OK);

        // 1. Verify slot 7 is registered via `bridge_entry!(cs_on_clock_set_rate)` so Win64
        //    `xmm2` is decoded properly on Apple Silicon.
        let vt = std::ptr::read_unaligned(clock_sink as *const *const usize);
        let slot7 = std::ptr::read_unaligned(vt.add(7));
        assert_eq!(slot7, crate::bridge_entry!(cs_on_clock_set_rate) as usize);

        // 2. Incoming direction: invoke slot 7 via `call_guest8_xmm` (putting `1.75f32` ONLY in
        //    `xmm[2]`, with `r8 = 0` to prove `xmm2` is read rather than integer slot 3) and
        //    verify `TestGrabberCallback::gcb_on_rate` receives `(999_000, 1.75f32)`.
        let (hr1, _) = crate::call_guest8_xmm(
            slot7,
            clock_sink as u64,
            999_000u64,
            0,
            0,
            0,
            0,
            0,
            0,
            [0, 0, (1.75f32).to_bits() as u128, 0],
        );
        assert_eq!(hr1 as HRESULT, S_OK);
        assert_eq!(log.0.lock().unwrap().rates, vec![(999_000, 1.75f32)]);

        // 3. Outgoing direction: install a scoped XMM guest dispatcher and verify forwarding to a
        //    guest `IMFSampleGrabberSinkCallback::OnClockSetRate` delivers `-0.5f32` in `xmm[2]`
        //    and preserves the callback's HRESULT.
        static CAPTURED: Mutex<Option<(u64, u64, u64, [u128; 4])>> = Mutex::new(None);
        unsafe fn fake_xmm_dispatch(
            addr: u64,
            rcx: u64,
            rdx: u64,
            _r8: u64,
            _r9: u64,
            _a5: u64,
            _a6: u64,
            _a7: u64,
            _a8: u64,
            xmm: [u128; 4],
        ) -> (u64, u128) {
            *CAPTURED.lock().unwrap() = Some((addr, rcx, rdx, xmm));
            (E_FAIL as u32 as u64, 0)
        }
        let cb_vtbl = std::ptr::read_unaligned(cb as *const *const usize);
        let expected_cb_slot7 = std::ptr::read_unaligned(cb_vtbl.add(7)) as u64;
        {
            let _guard = crate::tests::install_test_guest_xmm_dispatcher(Some(fake_xmm_dispatch));
            let hr2 = cs_on_clock_set_rate(clock_sink as usize, 123_456, -0.5f32);
            assert_eq!(hr2, E_FAIL);
        }
        let (got_addr, got_rcx, got_rdx, got_xmm) = CAPTURED.lock().unwrap().take().unwrap();
        assert_eq!(got_addr, expected_cb_slot7);
        assert_eq!(got_rcx, cb as u64);
        assert_eq!(got_rdx, 123_456u64);
        assert_eq!(got_xmm[2], (-0.5f32).to_bits() as u128);

        assert_eq!(com_call_slot(sink, 11, 0, 0, 0), S_OK);
        com_call_release(clock_sink);
        com_call_release(sink);
        com_call_release(act);
        com_call_release(cb);
        com_call_release(mt);
    }
}

#[test]
fn media_session_treats_request_sample_mf_e_end_of_stream_as_normal_completion() {
    unsafe {
        // Custom IMFMediaStream whose RequestSample returns MF_E_END_OF_STREAM (0xC00D3E84) once
        // exhausted instead of queuing MEEndOfStream.
        #[repr(C)]
        struct EosReturnStream {
            vtbl: *const usize,
            refs: AtomicU32,
            eq: usize,
            sd: usize,
            samples: Mutex<VecDeque<usize>>,
        }
        impl Drop for EosReturnStream {
            fn drop(&mut self) {
                for s in self.samples.get_mut().unwrap().drain(..) {
                    unsafe { com_call_release(s as *mut c_void) };
                }
                unsafe {
                    if self.sd != 0 {
                        com_call_release(self.sd as *mut c_void);
                    }
                    if self.eq != 0 {
                        com_call_release(self.eq as *mut c_void);
                    }
                }
            }
        }
        unsafe extern "win64" fn ers_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            write_null_out(ppv);
            let g = read_guid(riid).unwrap();
            if g == IID_IUnknown || g == IID_IMFMediaEventGenerator || g == IID_IMFMediaStream {
                (&*(this as *const EosReturnStream)).refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe extern "win64" fn ers_add_ref(this: usize) -> u32 {
            (&*(this as *const EosReturnStream)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn ers_release(this: usize) -> u32 {
            let s = &*(this as *const EosReturnStream);
            let prev = s.refs.fetch_sub(1, Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(this as *mut EosReturnStream));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn ers_get_ev(this: usize, f: u32, out: *mut *mut c_void) -> HRESULT {
            com_call_slot((&*(this as *const EosReturnStream)).eq as *mut c_void, 3, f as u64, out as u64, 0)
        }
        unsafe extern "win64" fn ers_begin_ev(this: usize, cb: *mut c_void, st: *mut c_void) -> HRESULT {
            com_call_slot((&*(this as *const EosReturnStream)).eq as *mut c_void, 4, cb as u64, st as u64, 0)
        }
        unsafe extern "win64" fn ers_end_ev(this: usize, ar: *mut c_void, out: *mut *mut c_void) -> HRESULT {
            com_call_slot((&*(this as *const EosReturnStream)).eq as *mut c_void, 5, ar as u64, out as u64, 0)
        }
        unsafe extern "win64" fn ers_queue_ev(
            this: usize,
            met: u32,
            ext: *const Guid,
            hr: HRESULT,
            pv: *const u8,
        ) -> HRESULT {
            com_call_slot_raw(
                (&*(this as *const EosReturnStream)).eq as *mut c_void,
                7,
                &[met as u64, ext as u64, hr as u32 as u64, pv as u64],
            )
            .unwrap() as HRESULT
        }
        unsafe extern "win64" fn ers_get_sd(this: usize, out: *mut *mut c_void) -> HRESULT {
            let sd = (&*(this as *const EosReturnStream)).sd as *mut c_void;
            com_call_add_ref(sd);
            std::ptr::write_unaligned(out, sd);
            S_OK
        }
        unsafe extern "win64" fn ers_request_sample(this: usize, _token: *mut c_void) -> HRESULT {
            let s = &*(this as *const EosReturnStream);
            let next = s.samples.lock().unwrap().pop_front();
            if let Some(sample) = next {
                let hr = com_call_slot_raw(
                    s.eq as *mut c_void,
                    8,
                    &[
                        ME_MEDIA_SAMPLE as u64,
                        (&Guid::ZERO as *const Guid) as u64,
                        S_OK as u32 as u64,
                        sample as u64,
                    ],
                )
                .unwrap() as HRESULT;
                com_call_release(sample as *mut c_void);
                hr
            } else {
                MF_E_END_OF_STREAM
            }
        }
        static ERS_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
        let ers_vtbl = ERS_VTBL.get_or_init(|| {
            register_vtable([
                ers_qi as *const () as usize,
                ers_add_ref as *const () as usize,
                ers_release as *const () as usize,
                ers_get_ev as *const () as usize,
                ers_begin_ev as *const () as usize,
                ers_end_ev as *const () as usize,
                ers_queue_ev as *const () as usize,
                tms_get_source as *const () as usize,
                ers_get_sd as *const () as usize,
                ers_request_sample as *const () as usize,
            ])
        });

        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);

        let make_eos_topo = |cb: *mut c_void, samples: Vec<*mut c_void>| {
            let mut act: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateSampleGrabberSinkActivate(mt, cb, &mut act), S_OK);
            let (source, pd, sd) = make_test_media_source(mt, Vec::new());
            // Swap TestMediaSource's inner stream to EosReturnStream.
            let mut stream_eq: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateEventQueue(&mut stream_eq), S_OK);
            com_call_add_ref(sd);
            let ers = Box::into_raw(Box::new(EosReturnStream {
                vtbl: ers_vtbl.as_ptr(),
                refs: AtomicU32::new(1),
                eq: stream_eq as usize,
                sd: sd as usize,
                samples: Mutex::new(samples.into_iter().map(|p| p as usize).collect()),
            })) as *mut c_void;
            let tsrc = &mut *(source as *mut TestMediaSource);
            let old_stream = std::mem::replace(&mut tsrc.stream, ers as usize);
            com_call_release(old_stream as *mut c_void);

            let mut src_node: *mut c_void = std::ptr::null_mut();
            let mut out_node: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &mut src_node), S_OK);
            assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut out_node), S_OK);
            assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_SOURCE as *const Guid) as u64, source as u64, 0), S_OK);
            assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_PRESENTATION_DESCRIPTOR as *const Guid) as u64, pd as u64, 0), S_OK);
            assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_STREAM_DESCRIPTOR as *const Guid) as u64, sd as u64, 0), S_OK);
            assert_eq!(com_call_slot(out_node, 33, act as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(src_node, 40, 0, out_node as u64, 0), S_OK);
            let mut topo: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateTopology(&mut topo), S_OK);
            assert_eq!(com_call_slot(topo, 34, src_node as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(topo, 34, out_node as u64, 0, 0), S_OK);
            com_call_release(src_node);
            com_call_release(out_node);
            (topo, source, pd, sd, act)
        };

        // topo1: 0 samples -> immediate MF_E_END_OF_STREAM on first RequestSample;
        // topo2 (queued): 1 sample -> MF_E_END_OF_STREAM on second RequestSample.
        // Both must complete cleanly with zero MEError events and finish with MESessionEnded.
        let (cb1, log1) = make_grabber_callback();
        let (cb2, log2) = make_grabber_callback();
        let (topo1, src1, pd1, sd1, act1) = make_eos_topo(cb1, Vec::new());
        let (topo2, src2, pd2, sd2, act2) =
            make_eos_topo(cb2, vec![make_sample_with_bytes(&[0xEE, 0x05], 0, 10, 10)]);

        let mut sess: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
        let s_get_ev: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            vslot(sess, 3);
        let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
            vslot(sess, 7);
        let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT =
            vslot(sess, 9);
        let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

        assert_eq!(s_set_topo(sess, 0, topo1), S_OK);
        assert_eq!(s_set_topo(sess, 0, topo2), S_OK);
        let pv_empty = [0u8; 24];
        assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

        let mut saw_ended = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !saw_ended && std::time::Instant::now() < deadline {
            let mut ev: *mut c_void = std::ptr::null_mut();
            if s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev) == S_OK && !ev.is_null() {
                let mut met = 0u32;
                let _ = com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0);
                com_call_release(ev);
                assert_ne!(met, ME_ERROR, "MF_E_END_OF_STREAM must not emit MEError");
                if met == ME_SESSION_ENDED {
                    saw_ended = true;
                }
            } else {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        assert!(saw_ended, "expected MESessionEnded after MF_E_END_OF_STREAM");
        assert!(log1.0.lock().unwrap().samples.is_empty());
        assert_eq!(log2.0.lock().unwrap().samples.len(), 1);
        assert_eq!(log2.0.lock().unwrap().samples[0].4, vec![0xEE, 0x05]);

        assert_eq!(s_shutdown(sess), S_OK);
        com_call_release(sess);
        for p in [
            topo1, src1, pd1, sd1, act1, cb1,
            topo2, src2, pd2, sd2, act2, cb2,
            mt,
        ] {
            com_call_release(p);
        }
    }
}

#[test]
fn sample_grabber_schedules_callbacks_against_presentation_clock_and_honors_ignore_clock() {
    unsafe {
        #[repr(C)]
        struct ManualTimeSource {
            vtbl_ts: *const usize,
            vtbl_sink: *const usize,
            refs: AtomicU32,
            state: Mutex<(u32, i64)>, // (clock_state, time_100ns)
        }
        const MTS_SINK_OFF: usize = std::mem::offset_of!(ManualTimeSource, vtbl_sink);
        unsafe fn mts_qi_inner(obj: &ManualTimeSource, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            write_null_out(ppv);
            let g = read_guid(riid).unwrap();
            let base = obj as *const ManualTimeSource as usize;
            if g == IID_IUnknown || g == IID_IMFClock || g == IID_IMFPresentationTimeSource {
                obj.refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, base as *mut c_void);
                return S_OK;
            }
            if g == IID_IMFClockStateSink {
                obj.refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, (base + MTS_SINK_OFF) as *mut c_void);
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe fn mts_rel_inner(base: *mut ManualTimeSource) -> u32 {
            let prev = (*base).refs.fetch_sub(1, Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(base));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn mts_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            mts_qi_inner(&*(this as *const ManualTimeSource), riid, ppv)
        }
        unsafe extern "win64" fn mts_add_ref(this: usize) -> u32 {
            (&*(this as *const ManualTimeSource)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn mts_release(this: usize) -> u32 {
            mts_rel_inner(this as *mut ManualTimeSource)
        }
        unsafe extern "win64" fn mts_get_chars(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 0x2); // MFCLOCK_CHARACTERISTICS_FLAG_FREQUENCY_10MHZ
            S_OK
        }
        unsafe extern "win64" fn mts_get_corr(this: usize, _r: u32, pt: *mut i64, ps: *mut i64) -> HRESULT {
            let g = (&*(this as *const ManualTimeSource)).state.lock().unwrap();
            std::ptr::write_unaligned(pt, g.1);
            std::ptr::write_unaligned(ps, g.1);
            S_OK
        }
        unsafe extern "win64" fn mts_get_cont(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 0);
            S_OK
        }
        unsafe extern "win64" fn mts_get_state(this: usize, _r: u32, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, (&*(this as *const ManualTimeSource)).state.lock().unwrap().0);
            S_OK
        }
        unsafe extern "win64" fn mts_get_props(_this: usize, out: *mut u8) -> HRESULT {
            std::ptr::write_bytes(out, 0, 48);
            std::ptr::write_unaligned(out.add(32) as *mut u64, 10_000_000);
            S_OK
        }
        unsafe extern "win64" fn mts_get_under(_this: usize, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            MF_E_NO_CLOCK
        }
        unsafe extern "win64" fn mtss_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            mts_qi_inner(&*((this - MTS_SINK_OFF) as *const ManualTimeSource), riid, ppv)
        }
        unsafe extern "win64" fn mtss_add_ref(this: usize) -> u32 {
            (&*((this - MTS_SINK_OFF) as *const ManualTimeSource)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn mtss_release(this: usize) -> u32 {
            mts_rel_inner((this - MTS_SINK_OFF) as *mut ManualTimeSource)
        }
        unsafe extern "win64" fn mtss_on_start(this: usize, _sys: i64, off: i64) -> HRESULT {
            let mut g = (&*((this - MTS_SINK_OFF) as *const ManualTimeSource)).state.lock().unwrap();
            g.0 = 1; // RUNNING
            g.1 = off;
            S_OK
        }
        unsafe extern "win64" fn mtss_on_stop(this: usize, _sys: i64) -> HRESULT {
            let mut g = (&*((this - MTS_SINK_OFF) as *const ManualTimeSource)).state.lock().unwrap();
            g.0 = 2; // STOPPED
            g.1 = 0;
            S_OK
        }
        unsafe extern "win64" fn mtss_on_pause(this: usize, _sys: i64) -> HRESULT {
            (&*((this - MTS_SINK_OFF) as *const ManualTimeSource)).state.lock().unwrap().0 = 3; // PAUSED
            S_OK
        }
        unsafe extern "win64" fn mtss_on_restart(this: usize, _sys: i64) -> HRESULT {
            (&*((this - MTS_SINK_OFF) as *const ManualTimeSource)).state.lock().unwrap().0 = 1; // RUNNING
            S_OK
        }
        unsafe extern "win64" fn mtss_on_rate(_this: usize, _sys: i64, _rate: f32) -> HRESULT {
            S_OK
        }
        static MTS_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
        static MTSS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        let vtbl_ts = MTS_VTBL.get_or_init(|| {
            register_vtable([
                mts_qi as *const () as usize,
                mts_add_ref as *const () as usize,
                mts_release as *const () as usize,
                mts_get_chars as *const () as usize,
                mts_get_corr as *const () as usize,
                mts_get_cont as *const () as usize,
                mts_get_state as *const () as usize,
                mts_get_props as *const () as usize,
                mts_get_under as *const () as usize,
            ])
        });
        let vtbl_sink = MTSS_VTBL.get_or_init(|| {
            register_vtable([
                mtss_qi as *const () as usize,
                mtss_add_ref as *const () as usize,
                mtss_release as *const () as usize,
                mtss_on_start as *const () as usize,
                mtss_on_stop as *const () as usize,
                mtss_on_pause as *const () as usize,
                mtss_on_restart as *const () as usize,
                mtss_on_rate as *const () as usize,
            ])
        });
        let make_manual_ts = || {
            Box::into_raw(Box::new(ManualTimeSource {
                vtbl_ts: vtbl_ts.as_ptr(),
                vtbl_sink: vtbl_sink.as_ptr(),
                refs: AtomicU32::new(1),
                state: Mutex::new((2, 0)),
            }))
        };

        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);
        let pv_empty = [0u8; 24];

        // 1. Default sample grabber (MF_SAMPLEGRABBERSINK_IGNORE_CLOCK unset) waits until the
        //    presentation clock reaches each sample's timestamp (and honors SAMPLE_TIME_OFFSET).
        {
            let (cb, log) = make_grabber_callback();
            let mut act: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateSampleGrabberSinkActivate(mt, cb, &mut act), S_OK);
            // Set a 100_000 (10ms) lead-time offset via MF_SAMPLEGRABBERSINK_SAMPLE_TIME_OFFSET.
            assert_eq!(
                com_call_slot(
                    act,
                    22, // IMFAttributes::SetUINT64
                    (&MF_SAMPLEGRABBERSINK_SAMPLE_TIME_OFFSET as *const Guid) as u64,
                    100_000u64,
                    0,
                ),
                S_OK
            );
            let (topo, src, pd, sd) = build_topology_with_existing_activate(
                mt,
                act,
                vec![
                    make_sample_with_bytes(&[0x01], 0, 500_000, 100_000),
                    make_sample_with_bytes(&[0x02], 0, 1_000_000, 100_000),
                ],
            );

            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
            let mut clk: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(sess, 14, (&mut clk as *mut *mut c_void) as u64, 0, 0), S_OK);
            let mts = make_manual_ts();
            assert_eq!(com_call_slot(clk, 8, mts as u64, 0, 0), S_OK); // SetTimeSource

            let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(sess, 7);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT = vslot(sess, 9);
            let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

            assert_eq!(s_set_topo(sess, 0, topo), S_OK);
            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

            // At clock = 0 (and even clock = 350_000 < 500_000 - 100_000 = 400_000), sample 1 must NOT fire!
            std::thread::sleep(std::time::Duration::from_millis(25));
            assert_eq!(log.0.lock().unwrap().samples.len(), 0);
            (*mts).state.lock().unwrap().1 = 350_000;
            std::thread::sleep(std::time::Duration::from_millis(20));
            assert_eq!(log.0.lock().unwrap().samples.len(), 0);

            // Advancing clock to 400_000 (= 500_000 - 100_000 offset) delivers sample 1 ONLY.
            (*mts).state.lock().unwrap().1 = 400_000;
            {
                let (m, cv) = &*log;
                let mut g = m.lock().unwrap();
                let dl = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while g.samples.is_empty() {
                    let rem = dl.saturating_duration_since(std::time::Instant::now());
                    assert!(!rem.is_zero(), "timed out waiting for scheduled sample 1");
                    let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                    g = ng;
                }
                assert_eq!(g.samples.len(), 1);
                assert_eq!(g.samples[0].4, vec![0x01]);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            assert_eq!(log.0.lock().unwrap().samples.len(), 1, "sample 2 must still wait for clock");

            // Advancing clock to 900_000 (= 1_000_000 - 100_000) delivers sample 2 and finishes session.
            (*mts).state.lock().unwrap().1 = 900_000;
            wait_for_session_event(sess, ME_SESSION_ENDED);
            {
                let g = log.0.lock().unwrap();
                assert_eq!(g.samples.len(), 2);
                assert_eq!(g.samples[1].4, vec![0x02]);
            }

            assert_eq!(s_shutdown(sess), S_OK);
            com_call_release(clk);
            com_call_release(mts as *mut c_void);
            com_call_release(sess);
            for p in [topo, src, pd, sd, act, cb] {
                com_call_release(p);
            }
        }

        // 2. Setting MF_SAMPLEGRABBERSINK_IGNORE_CLOCK = TRUE advertises MEDIASINK_RATELESS and
        //    delivers far-future samples immediately even while the presentation clock stays at 0.
        {
            let (cb, log) = make_grabber_callback();
            let mut act: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateSampleGrabberSinkActivate(mt, cb, &mut act), S_OK);
            assert_eq!(
                com_call_slot(
                    act,
                    21, // IMFAttributes::SetUINT32
                    (&MF_SAMPLEGRABBERSINK_IGNORE_CLOCK as *const Guid) as u64,
                    1u64,
                    0,
                ),
                S_OK
            );
            // Verify activated sink advertises MEDIASINK_FIXED_STREAMS | MEDIASINK_RATELESS (0x5).
            let mut sink: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    act,
                    33,
                    (&IID_IMFMediaSink as *const Guid) as u64,
                    (&mut sink as *mut *mut c_void) as u64,
                    0,
                ),
                S_OK
            );
            let mut chars = 0u32;
            assert_eq!(com_call_slot(sink, 3, (&mut chars as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(chars, MEDIASINK_FIXED_STREAMS | MEDIASINK_RATELESS);
            com_call_release(sink);

            let (topo, src, pd, sd) = build_topology_with_existing_activate(
                mt,
                act,
                vec![
                    make_sample_with_bytes(&[0xF1], 0, 50_000_000, 333_333),
                    make_sample_with_bytes(&[0xF2], 0, 100_000_000, 333_333),
                ],
            );

            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
            let mut clk: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(sess, 14, (&mut clk as *mut *mut c_void) as u64, 0, 0), S_OK);
            let mts = make_manual_ts();
            assert_eq!(com_call_slot(clk, 8, mts as u64, 0, 0), S_OK);

            let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(sess, 7);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT = vslot(sess, 9);
            let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

            assert_eq!(s_set_topo(sess, 0, topo), S_OK);
            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);
            // Clock remains frozen at 0, yet both 5s/10s future samples deliver immediately!
            wait_for_session_event(sess, ME_SESSION_ENDED);
            {
                let g = log.0.lock().unwrap();
                let payloads: Vec<Vec<u8>> = g.samples.iter().map(|s| s.4.clone()).collect();
                assert_eq!(payloads, vec![vec![0xF1], vec![0xF2]]);
            }

            assert_eq!(s_shutdown(sess), S_OK);
            com_call_release(clk);
            com_call_release(mts as *mut c_void);
            com_call_release(sess);
            for p in [topo, src, pd, sd, act, cb] {
                com_call_release(p);
            }
        }

        com_call_release(mt);
    }
}

#[test]
fn media_session_honors_stream_sink_demand_and_backpressure() {
    unsafe {
        // Custom async IMFMediaSink + IMFStreamSink with strict capacity = 1:
        // rejects any ProcessSample without a prior MEStreamSinkRequestSample with MF_E_NOTACCEPTING.
        const MF_E_NOTACCEPTING: HRESULT = 0xC00D_36B5u32 as HRESULT;

        struct LimitedSinkState {
            eq: usize,
            clock: usize,
            credits: u32,
            overruns: u32,
            received: Vec<Vec<u8>>,
        }

        #[repr(C)]
        struct LimitedStreamSink {
            vtbl: *const usize,
            refs: AtomicU32,
            shared: Arc<(Mutex<LimitedSinkState>, Condvar)>,
            parent: usize,
        }

        #[repr(C)]
        struct LimitedMediaSink {
            vtbl_sink: *const usize,
            vtbl_cs: *const usize,
            refs: AtomicU32,
            shared: Arc<(Mutex<LimitedSinkState>, Condvar)>,
            stream: usize,
        }
        const LMS_CS_OFF: usize = std::mem::offset_of!(LimitedMediaSink, vtbl_cs);

        impl Drop for LimitedMediaSink {
            fn drop(&mut self) {
                let (eq, clk) = {
                    let mut st = self.shared.0.lock().unwrap();
                    (
                        std::mem::replace(&mut st.eq, 0),
                        std::mem::replace(&mut st.clock, 0),
                    )
                };
                unsafe {
                    if self.stream != 0 {
                        com_call_release(self.stream as *mut c_void);
                    }
                    if clk != 0 {
                        com_call_release(clk as *mut c_void);
                    }
                    if eq != 0 {
                        com_call_release(eq as *mut c_void);
                    }
                }
            }
        }

        unsafe extern "win64" fn lss_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            write_null_out(ppv);
            let g = read_guid(riid).unwrap();
            if g == IID_IUnknown || g == IID_IMFMediaEventGenerator || g == IID_IMFStreamSink {
                (&*(this as *const LimitedStreamSink)).refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe extern "win64" fn lss_add_ref(this: usize) -> u32 {
            (&*(this as *const LimitedStreamSink)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn lss_release(this: usize) -> u32 {
            let s = &*(this as *const LimitedStreamSink);
            let prev = s.refs.fetch_sub(1, Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(this as *mut LimitedStreamSink));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn lss_get_ev(this: usize, f: u32, out: *mut *mut c_void) -> HRESULT {
            let eq = (&*(this as *const LimitedStreamSink)).shared.0.lock().unwrap().eq;
            com_call_slot(eq as *mut c_void, 3, f as u64, out as u64, 0)
        }
        unsafe extern "win64" fn lss_begin_ev(this: usize, cb: *mut c_void, st: *mut c_void) -> HRESULT {
            let eq = (&*(this as *const LimitedStreamSink)).shared.0.lock().unwrap().eq;
            com_call_slot(eq as *mut c_void, 4, cb as u64, st as u64, 0)
        }
        unsafe extern "win64" fn lss_end_ev(this: usize, ar: *mut c_void, out: *mut *mut c_void) -> HRESULT {
            let eq = (&*(this as *const LimitedStreamSink)).shared.0.lock().unwrap().eq;
            com_call_slot(eq as *mut c_void, 5, ar as u64, out as u64, 0)
        }
        unsafe extern "win64" fn lss_queue_ev(
            this: usize,
            met: u32,
            ext: *const Guid,
            hr: HRESULT,
            pv: *const u8,
        ) -> HRESULT {
            let eq = (&*(this as *const LimitedStreamSink)).shared.0.lock().unwrap().eq;
            com_call_slot_raw(
                eq as *mut c_void,
                7,
                &[met as u64, ext as u64, hr as u32 as u64, pv as u64],
            )
            .unwrap() as HRESULT
        }
        unsafe extern "win64" fn lss_get_sink(this: usize, out: *mut *mut c_void) -> HRESULT {
            let p = (&*(this as *const LimitedStreamSink)).parent as *mut c_void;
            com_call_add_ref(p);
            std::ptr::write_unaligned(out, p);
            S_OK
        }
        unsafe extern "win64" fn lss_get_id(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 0);
            S_OK
        }
        unsafe extern "win64" fn lss_get_mth(_this: usize, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            E_FAIL
        }
        unsafe extern "win64" fn lss_process_sample(this: usize, sample: *mut c_void) -> HRESULT {
            let s = &*(this as *const LimitedStreamSink);
            let mut buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(sample, 41, (&mut buf as *mut *mut c_void) as u64, 0, 0), S_OK);
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut max_len = 0u32;
            let mut cur_len = 0u32;
            assert_eq!(
                com_call_slot(
                    buf,
                    3,
                    (&mut data as *mut *mut u8) as u64,
                    (&mut max_len as *mut u32) as u64,
                    (&mut cur_len as *mut u32) as u64,
                ),
                S_OK
            );
            let bytes = std::slice::from_raw_parts(data, cur_len as usize).to_vec();
            let _ = com_call_slot(buf, 4, 0, 0, 0);
            com_call_release(buf);

            let mut st = s.shared.0.lock().unwrap();
            if st.credits == 0 {
                st.overruns += 1;
                s.shared.1.notify_all();
                return MF_E_NOTACCEPTING;
            }
            st.credits -= 1;
            st.received.push(bytes);
            s.shared.1.notify_all();
            // Intentionally do NOT emit MEStreamSinkRequestSample yet — the test controls
            // backpressure by granting the next credit asynchronously!
            S_OK
        }
        unsafe extern "win64" fn lss_marker(
            this: usize,
            _t: u32,
            _m: *const u8,
            pv_ctx: *const u8,
        ) -> HRESULT {
            let eq = (&*(this as *const LimitedStreamSink)).shared.0.lock().unwrap().eq;
            com_call_slot_raw(
                eq as *mut c_void,
                7,
                &[
                    ME_STREAM_SINK_MARKER as u64,
                    (&Guid::ZERO as *const Guid) as u64,
                    S_OK as u32 as u64,
                    pv_ctx as u64,
                ],
            )
            .unwrap() as HRESULT
        }
        unsafe extern "win64" fn lss_flush(_this: usize) -> HRESULT {
            S_OK
        }

        unsafe fn lms_qi_inner(obj: &LimitedMediaSink, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            write_null_out(ppv);
            let g = read_guid(riid).unwrap();
            let base = obj as *const LimitedMediaSink as usize;
            if g == IID_IUnknown || g == IID_IMFMediaSink {
                obj.refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, base as *mut c_void);
                return S_OK;
            }
            if g == IID_IMFClockStateSink {
                obj.refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, (base + LMS_CS_OFF) as *mut c_void);
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe fn lms_rel_inner(base: *mut LimitedMediaSink) -> u32 {
            let prev = (*base).refs.fetch_sub(1, Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(base));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn lms_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            lms_qi_inner(&*(this as *const LimitedMediaSink), riid, ppv)
        }
        unsafe extern "win64" fn lms_add_ref(this: usize) -> u32 {
            (&*(this as *const LimitedMediaSink)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn lms_release(this: usize) -> u32 {
            lms_rel_inner(this as *mut LimitedMediaSink)
        }
        unsafe extern "win64" fn lms_get_chars(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, MEDIASINK_FIXED_STREAMS);
            S_OK
        }
        unsafe extern "win64" fn lms_add_ss(_this: usize, _id: u32, _mt: *mut c_void, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            MF_E_STREAMSINKS_FIXED
        }
        unsafe extern "win64" fn lms_rem_ss(_this: usize, _id: u32) -> HRESULT {
            MF_E_STREAMSINKS_FIXED
        }
        unsafe extern "win64" fn lms_get_cnt(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 1);
            S_OK
        }
        unsafe extern "win64" fn lms_get_by_idx(this: usize, idx: u32, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            if idx != 0 {
                return MF_E_INVALIDINDEX;
            }
            let s = (&*(this as *const LimitedMediaSink)).stream as *mut c_void;
            com_call_add_ref(s);
            std::ptr::write_unaligned(out, s);
            S_OK
        }
        unsafe extern "win64" fn lms_get_by_id(this: usize, id: u32, out: *mut *mut c_void) -> HRESULT {
            lms_get_by_idx(this, id, out)
        }
        unsafe extern "win64" fn lms_set_clk(this: usize, clk: *mut c_void) -> HRESULT {
            let obj = &*(this as *const LimitedMediaSink);
            let cs_ptr = (this + LMS_CS_OFF) as *mut c_void;
            if !clk.is_null() {
                com_call_add_ref(clk);
            }
            let old = std::mem::replace(&mut obj.shared.0.lock().unwrap().clock, clk as usize);
            if old != 0 {
                let _ = com_call_slot(old as *mut c_void, 12, cs_ptr as u64, 0, 0);
                com_call_release(old as *mut c_void);
            }
            if !clk.is_null() {
                let _ = com_call_slot(clk, 11, cs_ptr as u64, 0, 0);
            }
            S_OK
        }
        unsafe extern "win64" fn lms_get_clk(this: usize, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            let c = (&*(this as *const LimitedMediaSink)).shared.0.lock().unwrap().clock;
            if c == 0 {
                return MF_E_NO_CLOCK;
            }
            com_call_add_ref(c as *mut c_void);
            std::ptr::write_unaligned(out, c as *mut c_void);
            S_OK
        }
        unsafe extern "win64" fn lms_shutdown(this: usize) -> HRESULT {
            let obj = &*(this as *const LimitedMediaSink);
            let cs_ptr = (this + LMS_CS_OFF) as *mut c_void;
            let (old_clk, eq) = {
                let mut st = obj.shared.0.lock().unwrap();
                (std::mem::replace(&mut st.clock, 0), st.eq)
            };
            if old_clk != 0 {
                let _ = com_call_slot(old_clk as *mut c_void, 12, cs_ptr as u64, 0, 0);
                com_call_release(old_clk as *mut c_void);
            }
            if eq != 0 {
                let _ = com_call_slot(eq as *mut c_void, 9, 0, 0, 0);
            }
            S_OK
        }
        unsafe extern "win64" fn lmscs_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            lms_qi_inner(&*((this - LMS_CS_OFF) as *const LimitedMediaSink), riid, ppv)
        }
        unsafe extern "win64" fn lmscs_add_ref(this: usize) -> u32 {
            (&*((this - LMS_CS_OFF) as *const LimitedMediaSink)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn lmscs_release(this: usize) -> u32 {
            lms_rel_inner((this - LMS_CS_OFF) as *mut LimitedMediaSink)
        }
        unsafe extern "win64" fn lmscs_on_start(this: usize, _sys: i64, _off: i64) -> HRESULT {
            let obj = &*((this - LMS_CS_OFF) as *const LimitedMediaSink);
            let eq = {
                let mut st = obj.shared.0.lock().unwrap();
                st.credits += 1;
                st.eq
            };
            let _ = com_call_slot_raw(
                eq as *mut c_void,
                7,
                &[ME_STREAM_SINK_STARTED as u64, (&Guid::ZERO as *const Guid) as u64, S_OK as u32 as u64, 0],
            );
            let _ = com_call_slot_raw(
                eq as *mut c_void,
                7,
                &[ME_STREAM_SINK_REQUEST_SAMPLE as u64, (&Guid::ZERO as *const Guid) as u64, S_OK as u32 as u64, 0],
            );
            S_OK
        }
        unsafe extern "win64" fn lmscs_noop1(_this: usize, _a: i64) -> HRESULT {
            S_OK
        }
        unsafe extern "win64" fn lmscs_rate(_this: usize, _a: i64, _r: f32) -> HRESULT {
            S_OK
        }

        static LSS_VTBL: OnceLock<[usize; 13]> = OnceLock::new();
        static LMS_VTBL: OnceLock<[usize; 12]> = OnceLock::new();
        static LMSCS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        let lss_v = LSS_VTBL.get_or_init(|| {
            register_vtable([
                lss_qi as *const () as usize,
                lss_add_ref as *const () as usize,
                lss_release as *const () as usize,
                lss_get_ev as *const () as usize,
                lss_begin_ev as *const () as usize,
                lss_end_ev as *const () as usize,
                lss_queue_ev as *const () as usize,
                lss_get_sink as *const () as usize,
                lss_get_id as *const () as usize,
                lss_get_mth as *const () as usize,
                lss_process_sample as *const () as usize,
                lss_marker as *const () as usize,
                lss_flush as *const () as usize,
            ])
        });
        let lms_v = LMS_VTBL.get_or_init(|| {
            register_vtable([
                lms_qi as *const () as usize,
                lms_add_ref as *const () as usize,
                lms_release as *const () as usize,
                lms_get_chars as *const () as usize,
                lms_add_ss as *const () as usize,
                lms_rem_ss as *const () as usize,
                lms_get_cnt as *const () as usize,
                lms_get_by_idx as *const () as usize,
                lms_get_by_id as *const () as usize,
                lms_set_clk as *const () as usize,
                lms_get_clk as *const () as usize,
                lms_shutdown as *const () as usize,
            ])
        });
        let lmscs_v = LMSCS_VTBL.get_or_init(|| {
            register_vtable([
                lmscs_qi as *const () as usize,
                lmscs_add_ref as *const () as usize,
                lmscs_release as *const () as usize,
                lmscs_on_start as *const () as usize,
                lmscs_noop1 as *const () as usize,
                lmscs_noop1 as *const () as usize,
                lmscs_noop1 as *const () as usize,
                lmscs_rate as *const () as usize,
            ])
        });

        let mut eq: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateEventQueue(&mut eq), S_OK);
        let shared = Arc::new((
            Mutex::new(LimitedSinkState {
                eq: eq as usize,
                clock: 0,
                credits: 0,
                overruns: 0,
                received: Vec::new(),
            }),
            Condvar::new(),
        ));
        let stream = Box::into_raw(Box::new(LimitedStreamSink {
            vtbl: lss_v.as_ptr(),
            refs: AtomicU32::new(1),
            shared: Arc::clone(&shared),
            parent: 0,
        }));
        let sink = Box::into_raw(Box::new(LimitedMediaSink {
            vtbl_sink: lms_v.as_ptr(),
            vtbl_cs: lmscs_v.as_ptr(),
            refs: AtomicU32::new(1),
            shared: Arc::clone(&shared),
            stream: stream as usize,
        }));
        (*stream).parent = sink as usize;

        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);

        let (src, pd, sd) = make_test_media_source(
            mt,
            vec![
                make_sample_with_bytes(&[0x10], 0, 10, 10),
                make_sample_with_bytes(&[0x20], 0, 20, 10),
                make_sample_with_bytes(&[0x30], 0, 30, 10),
            ],
        );

        let mut src_node: *mut c_void = std::ptr::null_mut();
        let mut out_node: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &mut src_node), S_OK);
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut out_node), S_OK);
        assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_SOURCE as *const Guid) as u64, src as u64, 0), S_OK);
        assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_PRESENTATION_DESCRIPTOR as *const Guid) as u64, pd as u64, 0), S_OK);
        assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_STREAM_DESCRIPTOR as *const Guid) as u64, sd as u64, 0), S_OK);
        assert_eq!(com_call_slot(out_node, 33, sink as u64, 0, 0), S_OK);
        assert_eq!(com_call_slot(src_node, 40, 0, out_node as u64, 0), S_OK);
        let mut topo: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopology(&mut topo), S_OK);
        assert_eq!(com_call_slot(topo, 34, src_node as u64, 0, 0), S_OK);
        assert_eq!(com_call_slot(topo, 34, out_node as u64, 0, 0), S_OK);
        com_call_release(src_node);
        com_call_release(out_node);

        let mut sess: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
        let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(sess, 7);
        let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT = vslot(sess, 9);
        let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

        assert_eq!(s_set_topo(sess, 0, topo), S_OK);
        let pv_empty = [0u8; 24];
        assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

        let grant_one_request = || {
            let eq_ptr = {
                let mut st = shared.0.lock().unwrap();
                st.credits += 1;
                st.eq
            };
            assert_eq!(
                com_call_slot_raw(
                    eq_ptr as *mut c_void,
                    7,
                    &[
                        ME_STREAM_SINK_REQUEST_SAMPLE as u64,
                        (&Guid::ZERO as *const Guid) as u64,
                        S_OK as u32 as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
        };

        let wait_received = |expected_len: usize| {
            let (m, cv) = &*shared;
            let mut st = m.lock().unwrap();
            let dl = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while st.received.len() < expected_len {
                let rem = dl.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "timed out waiting for sample {expected_len}");
                let (ns, _) = cv.wait_timeout(st, rem).unwrap();
                st = ns;
            }
            assert_eq!(st.overruns, 0, "pump must never overrun a sink without demand");
            assert_eq!(st.received.len(), expected_len);
        };

        // 1st sample arrives from OnClockStart's single MEStreamSinkRequestSample.
        wait_received(1);
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(shared.0.lock().unwrap().received.len(), 1);
        assert_eq!(shared.0.lock().unwrap().overruns, 0);

        // Grant demand for 2nd sample only -> receives 2nd and pauses again.
        grant_one_request();
        wait_received(2);
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(shared.0.lock().unwrap().received.len(), 2);
        assert_eq!(shared.0.lock().unwrap().overruns, 0);

        // Grant demand for 3rd sample -> receives 3rd, then grant one more to pull MEEndOfStream.
        grant_one_request();
        wait_received(3);
        grant_one_request();
        wait_for_session_event(sess, ME_SESSION_ENDED);

        {
            let st = shared.0.lock().unwrap();
            assert_eq!(st.overruns, 0);
            assert_eq!(st.received, vec![vec![0x10], vec![0x20], vec![0x30]]);
        }

        assert_eq!(s_shutdown(sess), S_OK);
        com_call_release(sess);
        for p in [topo, src, pd, sd, sink as *mut c_void, mt] {
            com_call_release(p);
        }
    }
}

#[test]
fn media_session_waits_for_sink_eos_marker_before_promoting_queued_topology() {
    unsafe {
        // Custom stream that queues its final MEMediaSample AND immediately queues MEEndOfStream
        // in the same RequestSample call, simulating a source that signals EOS right after its
        // last sample while the sample grabber still has that sample scheduled against the clock.
        #[repr(C)]
        struct ImmediateEosStream {
            vtbl: *const usize,
            refs: AtomicU32,
            eq: usize,
            sd: usize,
            samples: Mutex<VecDeque<usize>>,
        }
        impl Drop for ImmediateEosStream {
            fn drop(&mut self) {
                for s in self.samples.get_mut().unwrap().drain(..) {
                    unsafe { com_call_release(s as *mut c_void) };
                }
                unsafe {
                    if self.sd != 0 {
                        com_call_release(self.sd as *mut c_void);
                    }
                    if self.eq != 0 {
                        com_call_release(self.eq as *mut c_void);
                    }
                }
            }
        }
        unsafe extern "win64" fn ies_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            write_null_out(ppv);
            let g = read_guid(riid).unwrap();
            if g == IID_IUnknown || g == IID_IMFMediaEventGenerator || g == IID_IMFMediaStream {
                (&*(this as *const ImmediateEosStream)).refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe extern "win64" fn ies_add_ref(this: usize) -> u32 {
            (&*(this as *const ImmediateEosStream)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn ies_release(this: usize) -> u32 {
            let s = &*(this as *const ImmediateEosStream);
            let prev = s.refs.fetch_sub(1, Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(this as *mut ImmediateEosStream));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn ies_get_ev(this: usize, f: u32, out: *mut *mut c_void) -> HRESULT {
            com_call_slot((&*(this as *const ImmediateEosStream)).eq as *mut c_void, 3, f as u64, out as u64, 0)
        }
        unsafe extern "win64" fn ies_begin_ev(this: usize, cb: *mut c_void, st: *mut c_void) -> HRESULT {
            com_call_slot((&*(this as *const ImmediateEosStream)).eq as *mut c_void, 4, cb as u64, st as u64, 0)
        }
        unsafe extern "win64" fn ies_end_ev(this: usize, ar: *mut c_void, out: *mut *mut c_void) -> HRESULT {
            com_call_slot((&*(this as *const ImmediateEosStream)).eq as *mut c_void, 5, ar as u64, out as u64, 0)
        }
        unsafe extern "win64" fn ies_queue_ev(
            this: usize,
            met: u32,
            ext: *const Guid,
            hr: HRESULT,
            pv: *const u8,
        ) -> HRESULT {
            com_call_slot_raw(
                (&*(this as *const ImmediateEosStream)).eq as *mut c_void,
                7,
                &[met as u64, ext as u64, hr as u32 as u64, pv as u64],
            )
            .unwrap() as HRESULT
        }
        unsafe extern "win64" fn ies_get_sd(this: usize, out: *mut *mut c_void) -> HRESULT {
            let sd = (&*(this as *const ImmediateEosStream)).sd as *mut c_void;
            com_call_add_ref(sd);
            std::ptr::write_unaligned(out, sd);
            S_OK
        }
        unsafe extern "win64" fn ies_request_sample(this: usize, _token: *mut c_void) -> HRESULT {
            let s = &*(this as *const ImmediateEosStream);
            let mut q = s.samples.lock().unwrap();
            let next = q.pop_front();
            let empty_after = q.is_empty();
            drop(q);
            if let Some(sample) = next {
                let hr = com_call_slot_raw(
                    s.eq as *mut c_void,
                    8,
                    &[
                        ME_MEDIA_SAMPLE as u64,
                        (&Guid::ZERO as *const Guid) as u64,
                        S_OK as u32 as u64,
                        sample as u64,
                    ],
                )
                .unwrap() as HRESULT;
                com_call_release(sample as *mut c_void);
                if hr < 0 {
                    return hr;
                }
                if empty_after {
                    let _ = com_call_slot_raw(
                        s.eq as *mut c_void,
                        7,
                        &[
                            ME_END_OF_STREAM as u64,
                            (&Guid::ZERO as *const Guid) as u64,
                            S_OK as u32 as u64,
                            0,
                        ],
                    );
                }
                S_OK
            } else {
                MF_E_END_OF_STREAM
            }
        }
        static IES_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
        let ies_vtbl = IES_VTBL.get_or_init(|| {
            register_vtable([
                ies_qi as *const () as usize,
                ies_add_ref as *const () as usize,
                ies_release as *const () as usize,
                ies_get_ev as *const () as usize,
                ies_begin_ev as *const () as usize,
                ies_end_ev as *const () as usize,
                ies_queue_ev as *const () as usize,
                tms_get_source as *const () as usize,
                ies_get_sd as *const () as usize,
                ies_request_sample as *const () as usize,
            ])
        });

        #[repr(C)]
        struct ControlledTimeSource {
            vtbl_ts: *const usize,
            vtbl_sink: *const usize,
            refs: AtomicU32,
            state: Mutex<(u32, i64, HRESULT)>, // (clock_state, time_100ns, start_hr)
        }
        const CTS_SINK_OFF: usize = std::mem::offset_of!(ControlledTimeSource, vtbl_sink);
        unsafe fn cts_qi_inner(obj: &ControlledTimeSource, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            write_null_out(ppv);
            let g = read_guid(riid).unwrap();
            let base = obj as *const ControlledTimeSource as usize;
            if g == IID_IUnknown || g == IID_IMFClock || g == IID_IMFPresentationTimeSource {
                obj.refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, base as *mut c_void);
                return S_OK;
            }
            if g == IID_IMFClockStateSink {
                obj.refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, (base + CTS_SINK_OFF) as *mut c_void);
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe fn cts_rel_inner(base: *mut ControlledTimeSource) -> u32 {
            let prev = (*base).refs.fetch_sub(1, Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(base));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn cts_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            cts_qi_inner(&*(this as *const ControlledTimeSource), riid, ppv)
        }
        unsafe extern "win64" fn cts_add_ref(this: usize) -> u32 {
            (&*(this as *const ControlledTimeSource)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn cts_release(this: usize) -> u32 {
            cts_rel_inner(this as *mut ControlledTimeSource)
        }
        unsafe extern "win64" fn cts_get_chars(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 0x2);
            S_OK
        }
        unsafe extern "win64" fn cts_get_corr(this: usize, _r: u32, pt: *mut i64, ps: *mut i64) -> HRESULT {
            let g = (&*(this as *const ControlledTimeSource)).state.lock().unwrap();
            std::ptr::write_unaligned(pt, g.1);
            std::ptr::write_unaligned(ps, g.1);
            S_OK
        }
        unsafe extern "win64" fn cts_get_cont(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 0);
            S_OK
        }
        unsafe extern "win64" fn cts_get_state(this: usize, _r: u32, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, (&*(this as *const ControlledTimeSource)).state.lock().unwrap().0);
            S_OK
        }
        unsafe extern "win64" fn cts_get_props(_this: usize, out: *mut u8) -> HRESULT {
            std::ptr::write_bytes(out, 0, 48);
            std::ptr::write_unaligned(out.add(32) as *mut u64, 10_000_000);
            S_OK
        }
        unsafe extern "win64" fn cts_get_under(_this: usize, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            MF_E_NO_CLOCK
        }
        unsafe extern "win64" fn ctss_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            cts_qi_inner(&*((this - CTS_SINK_OFF) as *const ControlledTimeSource), riid, ppv)
        }
        unsafe extern "win64" fn ctss_add_ref(this: usize) -> u32 {
            (&*((this - CTS_SINK_OFF) as *const ControlledTimeSource)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn ctss_release(this: usize) -> u32 {
            cts_rel_inner((this - CTS_SINK_OFF) as *mut ControlledTimeSource)
        }
        unsafe extern "win64" fn ctss_on_start(this: usize, _sys: i64, off: i64) -> HRESULT {
            let mut g = (&*((this - CTS_SINK_OFF) as *const ControlledTimeSource)).state.lock().unwrap();
            if g.2 < 0 {
                return g.2;
            }
            g.0 = 1;
            g.1 = off;
            S_OK
        }
        unsafe extern "win64" fn ctss_on_stop(this: usize, _sys: i64) -> HRESULT {
            let mut g = (&*((this - CTS_SINK_OFF) as *const ControlledTimeSource)).state.lock().unwrap();
            g.0 = 2;
            g.1 = 0;
            S_OK
        }
        unsafe extern "win64" fn ctss_on_pause(this: usize, _sys: i64) -> HRESULT {
            (&*((this - CTS_SINK_OFF) as *const ControlledTimeSource)).state.lock().unwrap().0 = 3;
            S_OK
        }
        unsafe extern "win64" fn ctss_on_restart(this: usize, _sys: i64) -> HRESULT {
            let mut g = (&*((this - CTS_SINK_OFF) as *const ControlledTimeSource)).state.lock().unwrap();
            if g.2 < 0 {
                return g.2;
            }
            g.0 = 1;
            S_OK
        }
        unsafe extern "win64" fn ctss_on_rate(_this: usize, _sys: i64, _rate: f32) -> HRESULT {
            S_OK
        }
        static CTS_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
        static CTSS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        let vtbl_ts = CTS_VTBL.get_or_init(|| {
            register_vtable([
                cts_qi as *const () as usize,
                cts_add_ref as *const () as usize,
                cts_release as *const () as usize,
                cts_get_chars as *const () as usize,
                cts_get_corr as *const () as usize,
                cts_get_cont as *const () as usize,
                cts_get_state as *const () as usize,
                cts_get_props as *const () as usize,
                cts_get_under as *const () as usize,
            ])
        });
        let vtbl_sink = CTSS_VTBL.get_or_init(|| {
            register_vtable([
                ctss_qi as *const () as usize,
                ctss_add_ref as *const () as usize,
                ctss_release as *const () as usize,
                ctss_on_start as *const () as usize,
                ctss_on_stop as *const () as usize,
                ctss_on_pause as *const () as usize,
                ctss_on_restart as *const () as usize,
                ctss_on_rate as *const () as usize,
            ])
        });

        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);

        let (cb1, log1) = make_grabber_callback();
        let (cb2, log2) = make_grabber_callback();

        // Build topo1 with ImmediateEosStream delivering a future-scheduled sample (t = 500_000)
        // followed immediately by MEEndOfStream.
        let (topo1, src1, pd1, sd1, act1) = build_single_stream_topology(mt, cb1, Vec::new());
        let mut s1_eq: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateEventQueue(&mut s1_eq), S_OK);
        com_call_add_ref(sd1);
        let ies = Box::into_raw(Box::new(ImmediateEosStream {
            vtbl: ies_vtbl.as_ptr(),
            refs: AtomicU32::new(1),
            eq: s1_eq as usize,
            sd: sd1 as usize,
            samples: Mutex::new(VecDeque::from([make_sample_with_bytes(&[0x51], 0, 500_000, 100_000) as usize])),
        })) as *mut c_void;
        let old_s = std::mem::replace(&mut (*(src1 as *mut TestMediaSource)).stream, ies as usize);
        com_call_release(old_s as *mut c_void);

        // Queue topo2 with an immediate sample (t = 0).
        let (topo2, src2, pd2, sd2, act2) = build_single_stream_topology(
            mt,
            cb2,
            vec![make_sample_with_bytes(&[0x52], 0, 0, 100_000)],
        );

        let mut sess: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
        let mut clk: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_slot(sess, 14, (&mut clk as *mut *mut c_void) as u64, 0, 0), S_OK);
        let cts = Box::into_raw(Box::new(ControlledTimeSource {
            vtbl_ts: vtbl_ts.as_ptr(),
            vtbl_sink: vtbl_sink.as_ptr(),
            refs: AtomicU32::new(1),
            state: Mutex::new((2, 0, S_OK)),
        }));
        assert_eq!(com_call_slot(clk, 8, cts as u64, 0, 0), S_OK);

        let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(sess, 7);
        let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT = vslot(sess, 9);
        let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);
        let s_get_full: unsafe extern "win64" fn(*mut c_void, u32, u64, *mut *mut c_void) -> HRESULT =
            vslot(sess, 16);

        assert_eq!(s_set_topo(sess, 0, topo1), S_OK);
        assert_eq!(s_set_topo(sess, 0, topo2), S_OK);
        let pv_empty = [0u8; 24];
        assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

        // With clock frozen at 0, topo1's source already emitted MEEndOfStream, yet topo1's sink
        // still holds its scheduled sample (t = 500_000): session MUST wait for MEStreamSinkMarker
        // and MUST NOT shut down topo1's sink or promote topo2 early!
        std::thread::sleep(std::time::Duration::from_millis(30));
        {
            let g1 = log1.0.lock().unwrap();
            assert_eq!(g1.samples.len(), 0, "topo1 sample must wait for clock");
            assert_eq!(g1.shutdown, 0, "topo1 sink must NOT be shut down before pending sample fires");
        }
        assert_eq!(log2.0.lock().unwrap().started, 0, "topo2 must NOT start before topo1 drains");
        let mut cur_t: *mut c_void = std::ptr::null_mut();
        assert_eq!(s_get_full(sess, MFSESSION_GETFULLTOPOLOGY_CURRENT, 0, &mut cur_t), S_OK);
        assert_eq!(cur_t, topo1);
        com_call_release(cur_t);

        // Advance clock to 500_000: topo1 delivers [0x51], completes its EOS marker, shuts down
        // topo1's sink, promotes topo2 (which resets clock to 0), delivers [0x52], and ends!
        (*cts).state.lock().unwrap().1 = 500_000;
        wait_for_session_event(sess, ME_SESSION_ENDED);

        {
            let g1 = log1.0.lock().unwrap();
            assert_eq!(g1.samples.len(), 1);
            assert_eq!(g1.samples[0].4, vec![0x51]);
            assert_eq!(g1.shutdown, 1);
        }
        {
            let g2 = log2.0.lock().unwrap();
            assert_eq!(g2.samples.len(), 1);
            assert_eq!(g2.samples[0].4, vec![0x52]);
        }

        assert_eq!(s_shutdown(sess), S_OK);
        com_call_release(clk);
        com_call_release(cts as *mut c_void);
        com_call_release(sess);
        for p in [
            topo1, src1, pd1, sd1, act1, cb1,
            topo2, src2, pd2, sd2, act2, cb2,
            mt,
        ] {
            com_call_release(p);
        }
    }
}

#[test]
fn media_session_propagates_presentation_clock_start_failure_on_start_and_promote() {
    unsafe {
        #[repr(C)]
        struct FailingClockTs {
            vtbl_ts: *const usize,
            vtbl_sink: *const usize,
            refs: AtomicU32,
            start_hr: AtomicU32,
            clock_state: AtomicU32,
        }
        const FCT_SINK_OFF: usize = std::mem::offset_of!(FailingClockTs, vtbl_sink);
        unsafe fn fct_qi_inner(obj: &FailingClockTs, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            write_null_out(ppv);
            let g = read_guid(riid).unwrap();
            let base = obj as *const FailingClockTs as usize;
            if g == IID_IUnknown || g == IID_IMFClock || g == IID_IMFPresentationTimeSource {
                obj.refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, base as *mut c_void);
                return S_OK;
            }
            if g == IID_IMFClockStateSink {
                obj.refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, (base + FCT_SINK_OFF) as *mut c_void);
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe fn fct_rel_inner(base: *mut FailingClockTs) -> u32 {
            let prev = (*base).refs.fetch_sub(1, Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(base));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn fct_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            fct_qi_inner(&*(this as *const FailingClockTs), riid, ppv)
        }
        unsafe extern "win64" fn fct_add_ref(this: usize) -> u32 {
            (&*(this as *const FailingClockTs)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn fct_release(this: usize) -> u32 {
            fct_rel_inner(this as *mut FailingClockTs)
        }
        unsafe extern "win64" fn fct_get_chars(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 0x2);
            S_OK
        }
        unsafe extern "win64" fn fct_get_corr(_this: usize, _r: u32, pt: *mut i64, ps: *mut i64) -> HRESULT {
            std::ptr::write_unaligned(pt, 0);
            std::ptr::write_unaligned(ps, 0);
            S_OK
        }
        unsafe extern "win64" fn fct_get_cont(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 0);
            S_OK
        }
        unsafe extern "win64" fn fct_get_state(this: usize, _r: u32, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(
                out,
                (&*(this as *const FailingClockTs)).clock_state.load(Ordering::Acquire),
            );
            S_OK
        }
        unsafe extern "win64" fn fct_get_props(_this: usize, out: *mut u8) -> HRESULT {
            std::ptr::write_bytes(out, 0, 48);
            std::ptr::write_unaligned(out.add(32) as *mut u64, 10_000_000);
            S_OK
        }
        unsafe extern "win64" fn fct_get_under(_this: usize, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            MF_E_NO_CLOCK
        }
        unsafe extern "win64" fn fcts_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            fct_qi_inner(&*((this - FCT_SINK_OFF) as *const FailingClockTs), riid, ppv)
        }
        unsafe extern "win64" fn fcts_add_ref(this: usize) -> u32 {
            (&*((this - FCT_SINK_OFF) as *const FailingClockTs)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn fcts_release(this: usize) -> u32 {
            fct_rel_inner((this - FCT_SINK_OFF) as *mut FailingClockTs)
        }
        unsafe extern "win64" fn fcts_on_start(this: usize, _sys: i64, _off: i64) -> HRESULT {
            let ts = &*((this - FCT_SINK_OFF) as *const FailingClockTs);
            let hr = ts.start_hr.load(Ordering::Acquire) as HRESULT;
            if hr < 0 {
                return hr;
            }
            ts.clock_state.store(1, Ordering::Release);
            S_OK
        }
        unsafe extern "win64" fn fcts_on_stop(this: usize, _sys: i64) -> HRESULT {
            (&*((this - FCT_SINK_OFF) as *const FailingClockTs))
                .clock_state
                .store(2, Ordering::Release);
            S_OK
        }
        unsafe extern "win64" fn fcts_on_pause(this: usize, _sys: i64) -> HRESULT {
            (&*((this - FCT_SINK_OFF) as *const FailingClockTs))
                .clock_state
                .store(3, Ordering::Release);
            S_OK
        }
        unsafe extern "win64" fn fcts_on_restart(this: usize, _sys: i64) -> HRESULT {
            fcts_on_start(this, _sys, 0)
        }
        unsafe extern "win64" fn fcts_on_rate(_this: usize, _sys: i64, _r: f32) -> HRESULT {
            S_OK
        }
        static FCT_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
        static FCTS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        let vtbl_ts = FCT_VTBL.get_or_init(|| {
            register_vtable([
                fct_qi as *const () as usize,
                fct_add_ref as *const () as usize,
                fct_release as *const () as usize,
                fct_get_chars as *const () as usize,
                fct_get_corr as *const () as usize,
                fct_get_cont as *const () as usize,
                fct_get_state as *const () as usize,
                fct_get_props as *const () as usize,
                fct_get_under as *const () as usize,
            ])
        });
        let vtbl_sink = FCTS_VTBL.get_or_init(|| {
            register_vtable([
                fcts_qi as *const () as usize,
                fcts_add_ref as *const () as usize,
                fcts_release as *const () as usize,
                fcts_on_start as *const () as usize,
                fcts_on_stop as *const () as usize,
                fcts_on_pause as *const () as usize,
                fcts_on_restart as *const () as usize,
                fcts_on_rate as *const () as usize,
            ])
        });

        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);
        let pv_empty = [0u8; 24];

        // 1. Direct Start() when installed time source rejects OnClockStart:
        //    returns the failing HRESULT, stops newly started sources, restores Stopped state,
        //    and does NOT emit MESessionStarted.
        {
            let (cb, _log) = make_grabber_callback();
            let (topo, src, pd, sd, act) = build_single_stream_topology(
                mt,
                cb,
                vec![make_sample_with_bytes(&[0x77], 0, 0, 10)],
            );

            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
            let mut clk: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(sess, 14, (&mut clk as *mut *mut c_void) as u64, 0, 0), S_OK);
            let ts = Box::into_raw(Box::new(FailingClockTs {
                vtbl_ts: vtbl_ts.as_ptr(),
                vtbl_sink: vtbl_sink.as_ptr(),
                refs: AtomicU32::new(1),
                start_hr: AtomicU32::new(E_FAIL as u32),
                clock_state: AtomicU32::new(2),
            }));
            assert_eq!(com_call_slot(clk, 8, ts as u64, 0, 0), S_OK);

            let s_get_ev: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(sess, 3);
            let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(sess, 7);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT = vslot(sess, 9);
            let s_pause: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 10);
            let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

            assert_eq!(s_set_topo(sess, 0, topo), S_OK);
            // Drain MESessionTopologySet + READY.
            for _ in 0..2 {
                let mut ev: *mut c_void = std::ptr::null_mut();
                assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), S_OK);
                com_call_release(ev);
            }

            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), E_FAIL);
            assert_eq!((*(src as *const TestMediaSource)).starts.load(Ordering::Acquire), 1);
            assert_eq!(
                (*(src as *const TestMediaSource)).stops.load(Ordering::Acquire),
                1,
                "newly started source must be rolled back on clock Start failure"
            );
            assert_eq!(
                s_pause(sess),
                MF_E_INVALID_STATE_TRANSITION,
                "session state must not remain Started after clock Start failure"
            );
            let mut ev: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev),
                crate::misc::mfplat::MF_E_NO_EVENTS_AVAILABLE,
                "must not emit MESessionStarted on clock Start failure"
            );

            assert_eq!(s_shutdown(sess), S_OK);
            com_call_release(clk);
            com_call_release(ts as *mut c_void);
            com_call_release(sess);
            for p in [topo, src, pd, sd, act, cb] {
                com_call_release(p);
            }
        }

        // 2. Queued topology promotion when clock Start fails for topo2:
        //    stops topo2's source, transitions session out of Started, and emits MEError(E_FAIL)
        //    instead of stalling or emitting MESessionEnded.
        {
            #[repr(C)]
            struct ArmFailOnSampleCb {
                vtbl: *const usize,
                refs: AtomicU32,
                ts_ptr: usize,
            }
            unsafe extern "win64" fn af_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
                write_null_out(ppv);
                let g = read_guid(riid).unwrap();
                if g == IID_IUnknown || g == IID_IMFClockStateSink || g == IID_IMFSampleGrabberSinkCallback {
                    (&*(this as *const ArmFailOnSampleCb)).refs.fetch_add(1, Ordering::AcqRel);
                    std::ptr::write_unaligned(ppv, this as *mut c_void);
                    return S_OK;
                }
                E_NOINTERFACE
            }
            unsafe extern "win64" fn af_add_ref(this: usize) -> u32 {
                (&*(this as *const ArmFailOnSampleCb)).refs.fetch_add(1, Ordering::AcqRel) + 1
            }
            unsafe extern "win64" fn af_release(this: usize) -> u32 {
                let c = &*(this as *const ArmFailOnSampleCb);
                let prev = c.refs.fetch_sub(1, Ordering::Release);
                if prev == 1 {
                    std::sync::atomic::fence(Ordering::Acquire);
                    drop(Box::from_raw(this as *mut ArmFailOnSampleCb));
                    0
                } else {
                    prev.saturating_sub(1)
                }
            }
            unsafe extern "win64" fn af_on_process(
                this: usize,
                _m: *const Guid,
                _f: u32,
                _t: i64,
                _d: i64,
                _b: *const u8,
                _l: u32,
            ) -> HRESULT {
                let c = &*(this as *const ArmFailOnSampleCb);
                (*(c.ts_ptr as *const FailingClockTs))
                    .start_hr
                    .store(E_FAIL as u32, Ordering::Release);
                S_OK
            }
            unsafe extern "win64" fn af_on_shutdown(_this: usize) -> HRESULT {
                S_OK
            }
            static AF_VTBL: OnceLock<[usize; 11]> = OnceLock::new();
            let af_v = AF_VTBL.get_or_init(|| {
                register_vtable([
                    af_qi as *const () as usize,
                    af_add_ref as *const () as usize,
                    af_release as *const () as usize,
                    rgcb_noop2 as *const () as usize,
                    rgcb_noop1 as *const () as usize,
                    rgcb_noop1 as *const () as usize,
                    rgcb_noop1 as *const () as usize,
                    rgcb_noop_rate as *const () as usize,
                    rgcb_noop_clk as *const () as usize,
                    af_on_process as *const () as usize,
                    af_on_shutdown as *const () as usize,
                ])
            });

            let ts = Box::into_raw(Box::new(FailingClockTs {
                vtbl_ts: vtbl_ts.as_ptr(),
                vtbl_sink: vtbl_sink.as_ptr(),
                refs: AtomicU32::new(1),
                start_hr: AtomicU32::new(S_OK as u32),
                clock_state: AtomicU32::new(2),
            }));
            let cb1 = Box::into_raw(Box::new(ArmFailOnSampleCb {
                vtbl: af_v.as_ptr(),
                refs: AtomicU32::new(1),
                ts_ptr: ts as usize,
            })) as *mut c_void;
            let (cb2, _log2) = make_grabber_callback();

            let (topo1, src1, pd1, sd1, act1) = build_single_stream_topology(
                mt,
                cb1,
                vec![make_sample_with_bytes(&[0x11], 0, 0, 10)],
            );
            let (topo2, src2, pd2, sd2, act2) = build_single_stream_topology(
                mt,
                cb2,
                vec![make_sample_with_bytes(&[0x22], 0, 0, 10)],
            );

            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
            let mut clk: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(sess, 14, (&mut clk as *mut *mut c_void) as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(clk, 8, ts as u64, 0, 0), S_OK);

            let s_get_ev: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(sess, 3);
            let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(sess, 7);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT = vslot(sess, 9);
            let s_pause: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 10);
            let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

            assert_eq!(s_set_topo(sess, 0, topo1), S_OK);
            assert_eq!(s_set_topo(sess, 0, topo2), S_OK);
            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

            // Wait for MEError with E_FAIL when topo2 promotion hits clock Start failure.
            let mut saw_err_hr: Option<HRESULT> = None;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while saw_err_hr.is_none() && std::time::Instant::now() < deadline {
                let mut ev: *mut c_void = std::ptr::null_mut();
                if s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev) == S_OK && !ev.is_null() {
                    let mut met = 0u32;
                    let mut ev_hr: HRESULT = S_OK;
                    let _ = com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0);
                    let _ = com_call_slot(ev, 35, (&mut ev_hr as *mut HRESULT) as u64, 0, 0);
                    com_call_release(ev);
                    assert_ne!(met, ME_SESSION_ENDED, "failed promote clock Start must not emit MESessionEnded");
                    if met == ME_ERROR {
                        saw_err_hr = Some(ev_hr);
                    }
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            }
            assert_eq!(saw_err_hr, Some(E_FAIL));
            assert_eq!((*(src2 as *const TestMediaSource)).starts.load(Ordering::Acquire), 1);
            assert_eq!(
                (*(src2 as *const TestMediaSource)).stops.load(Ordering::Acquire),
                1,
                "promoted source must be stopped on clock Start failure"
            );
            assert_eq!(s_pause(sess), MF_E_INVALID_STATE_TRANSITION);

            assert_eq!(s_shutdown(sess), S_OK);
            com_call_release(clk);
            com_call_release(ts as *mut c_void);
            com_call_release(sess);
            for p in [
                topo1, src1, pd1, sd1, act1, cb1,
                topo2, src2, pd2, sd2, act2, cb2,
            ] {
                com_call_release(p);
            }
        }

        com_call_release(mt);
    }
}

#[test]
fn media_session_propagates_presentation_clock_pause_failure_off_pump_and_reentrant() {
    unsafe {
        #[repr(C)]
        struct PauseFailTs {
            vtbl_ts: *const usize,
            vtbl_sink: *const usize,
            refs: AtomicU32,
            clock_state: AtomicU32,
            time_100ns: Mutex<i64>,
            pause_hr: AtomicU32,
        }
        const PFT_SINK_OFF: usize = std::mem::offset_of!(PauseFailTs, vtbl_sink);
        unsafe fn pft_qi_inner(obj: &PauseFailTs, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            write_null_out(ppv);
            let g = read_guid(riid).unwrap();
            let base = obj as *const PauseFailTs as usize;
            if g == IID_IUnknown || g == IID_IMFClock || g == IID_IMFPresentationTimeSource {
                obj.refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, base as *mut c_void);
                return S_OK;
            }
            if g == IID_IMFClockStateSink {
                obj.refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, (base + PFT_SINK_OFF) as *mut c_void);
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe fn pft_rel_inner(base: *mut PauseFailTs) -> u32 {
            let prev = (*base).refs.fetch_sub(1, Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(base));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn pft_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            pft_qi_inner(&*(this as *const PauseFailTs), riid, ppv)
        }
        unsafe extern "win64" fn pft_add_ref(this: usize) -> u32 {
            (&*(this as *const PauseFailTs)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn pft_release(this: usize) -> u32 {
            pft_rel_inner(this as *mut PauseFailTs)
        }
        unsafe extern "win64" fn pft_get_chars(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 0x2);
            S_OK
        }
        unsafe extern "win64" fn pft_get_corr(this: usize, _r: u32, pt: *mut i64, ps: *mut i64) -> HRESULT {
            let t = *(&*(this as *const PauseFailTs)).time_100ns.lock().unwrap();
            std::ptr::write_unaligned(pt, t);
            std::ptr::write_unaligned(ps, t);
            S_OK
        }
        unsafe extern "win64" fn pft_get_cont(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 0);
            S_OK
        }
        unsafe extern "win64" fn pft_get_state(this: usize, _r: u32, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(
                out,
                (&*(this as *const PauseFailTs)).clock_state.load(Ordering::Acquire),
            );
            S_OK
        }
        unsafe extern "win64" fn pft_get_props(_this: usize, out: *mut u8) -> HRESULT {
            std::ptr::write_bytes(out, 0, 48);
            std::ptr::write_unaligned(out.add(32) as *mut u64, 10_000_000);
            S_OK
        }
        unsafe extern "win64" fn pft_get_under(_this: usize, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            MF_E_NO_CLOCK
        }
        unsafe extern "win64" fn pfts_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            pft_qi_inner(&*((this - PFT_SINK_OFF) as *const PauseFailTs), riid, ppv)
        }
        unsafe extern "win64" fn pfts_add_ref(this: usize) -> u32 {
            (&*((this - PFT_SINK_OFF) as *const PauseFailTs)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn pfts_release(this: usize) -> u32 {
            pft_rel_inner((this - PFT_SINK_OFF) as *mut PauseFailTs)
        }
        unsafe extern "win64" fn pfts_on_start(this: usize, _sys: i64, off: i64) -> HRESULT {
            let ts = &*((this - PFT_SINK_OFF) as *const PauseFailTs);
            *ts.time_100ns.lock().unwrap() = off;
            ts.clock_state.store(1, Ordering::Release);
            S_OK
        }
        unsafe extern "win64" fn pfts_on_stop(this: usize, _sys: i64) -> HRESULT {
            let ts = &*((this - PFT_SINK_OFF) as *const PauseFailTs);
            *ts.time_100ns.lock().unwrap() = 0;
            ts.clock_state.store(2, Ordering::Release);
            S_OK
        }
        unsafe extern "win64" fn pfts_on_pause(this: usize, _sys: i64) -> HRESULT {
            let ts = &*((this - PFT_SINK_OFF) as *const PauseFailTs);
            let hr = ts.pause_hr.load(Ordering::Acquire) as HRESULT;
            if hr < 0 {
                return hr;
            }
            ts.clock_state.store(3, Ordering::Release);
            S_OK
        }
        unsafe extern "win64" fn pfts_on_restart(this: usize, _sys: i64) -> HRESULT {
            (&*((this - PFT_SINK_OFF) as *const PauseFailTs))
                .clock_state
                .store(1, Ordering::Release);
            S_OK
        }
        unsafe extern "win64" fn pfts_on_rate(_this: usize, _sys: i64, _r: f32) -> HRESULT {
            S_OK
        }
        static PFT_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
        static PFTS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        let vtbl_ts = PFT_VTBL.get_or_init(|| {
            register_vtable([
                pft_qi as *const () as usize,
                pft_add_ref as *const () as usize,
                pft_release as *const () as usize,
                pft_get_chars as *const () as usize,
                pft_get_corr as *const () as usize,
                pft_get_cont as *const () as usize,
                pft_get_state as *const () as usize,
                pft_get_props as *const () as usize,
                pft_get_under as *const () as usize,
            ])
        });
        let vtbl_sink = PFTS_VTBL.get_or_init(|| {
            register_vtable([
                pfts_qi as *const () as usize,
                pfts_add_ref as *const () as usize,
                pfts_release as *const () as usize,
                pfts_on_start as *const () as usize,
                pfts_on_stop as *const () as usize,
                pfts_on_pause as *const () as usize,
                pfts_on_restart as *const () as usize,
                pfts_on_rate as *const () as usize,
            ])
        });

        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);
        let pv_empty = [0u8; 24];

        // 1. Off-pump Pause() when installed time source rejects OnClockPause:
        //    returns E_FAIL, rolls back source pause, keeps clock & playback running without MESessionPaused.
        {
            let (cb, log) = make_grabber_callback();
            let (topo, src, pd, sd, act) = build_single_stream_topology(
                mt,
                cb,
                vec![make_sample_with_bytes(&[0x91], 0, 500_000, 10_000)],
            );

            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
            let mut clk: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(sess, 14, (&mut clk as *mut *mut c_void) as u64, 0, 0), S_OK);
            let ts = Box::into_raw(Box::new(PauseFailTs {
                vtbl_ts: vtbl_ts.as_ptr(),
                vtbl_sink: vtbl_sink.as_ptr(),
                refs: AtomicU32::new(1),
                clock_state: AtomicU32::new(2),
                time_100ns: Mutex::new(0),
                pause_hr: AtomicU32::new(E_FAIL as u32),
            }));
            assert_eq!(com_call_slot(clk, 8, ts as u64, 0, 0), S_OK);

            let s_get_ev: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(sess, 3);
            let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(sess, 7);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT = vslot(sess, 9);
            let s_pause: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 10);
            let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

            assert_eq!(s_set_topo(sess, 0, topo), S_OK);
            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);
            // Drain SetTopology + READY + STARTED_SOURCE + MESessionStarted.
            wait_for_session_event(sess, ME_SESSION_STARTED);

            assert_eq!(s_pause(sess), E_FAIL);
            assert_eq!(log.0.lock().unwrap().paused, 0);
            let mut cstate = 0u32;
            assert_eq!(com_call_slot(clk, 6, 0, (&mut cstate as *mut u32) as u64, 0), S_OK);
            assert_eq!(cstate, 1, "clock must remain RUNNING when time source rejects OnClockPause");
            let mut ev: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev),
                crate::misc::mfplat::MF_E_NO_EVENTS_AVAILABLE
            );

            // Playback stayed running: advancing clock delivers sample and completes to MESessionEnded.
            *(*ts).time_100ns.lock().unwrap() = 500_000;
            wait_for_session_event(sess, ME_SESSION_ENDED);
            assert_eq!(log.0.lock().unwrap().samples.len(), 1);
            assert_eq!(log.0.lock().unwrap().samples[0].4, vec![0x91]);

            assert_eq!(s_shutdown(sess), S_OK);
            com_call_release(clk);
            com_call_release(ts as *mut c_void);
            com_call_release(sess);
            for p in [topo, src, pd, sd, act, cb] {
                com_call_release(p);
            }
        }

        // 2. Re-entrant Pause() inside OnProcessSample when time source rejects OnClockPause:
        //    returns E_FAIL immediately, keeps pump running through all 3 samples without MESessionPaused.
        {
            #[repr(C)]
            struct ReentrantClockPauseFailCb {
                vtbl: *const usize,
                refs: AtomicU32,
                session: Mutex<usize>,
                pause_hr: Mutex<Option<HRESULT>>,
                samples_seen: AtomicU32,
            }
            unsafe extern "win64" fn rcpf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
                write_null_out(ppv);
                let g = read_guid(riid).unwrap();
                if g == IID_IUnknown || g == IID_IMFClockStateSink || g == IID_IMFSampleGrabberSinkCallback {
                    (&*(this as *const ReentrantClockPauseFailCb)).refs.fetch_add(1, Ordering::AcqRel);
                    std::ptr::write_unaligned(ppv, this as *mut c_void);
                    return S_OK;
                }
                E_NOINTERFACE
            }
            unsafe extern "win64" fn rcpf_add_ref(this: usize) -> u32 {
                (&*(this as *const ReentrantClockPauseFailCb)).refs.fetch_add(1, Ordering::AcqRel) + 1
            }
            unsafe extern "win64" fn rcpf_release(this: usize) -> u32 {
                let c = &*(this as *const ReentrantClockPauseFailCb);
                let prev = c.refs.fetch_sub(1, Ordering::Release);
                if prev == 1 {
                    std::sync::atomic::fence(Ordering::Acquire);
                    drop(Box::from_raw(this as *mut ReentrantClockPauseFailCb));
                    0
                } else {
                    prev.saturating_sub(1)
                }
            }
            unsafe extern "win64" fn rcpf_on_process(
                this: usize,
                _m: *const Guid,
                _f: u32,
                _t: i64,
                _d: i64,
                _b: *const u8,
                _l: u32,
            ) -> HRESULT {
                let c = &*(this as *const ReentrantClockPauseFailCb);
                let n = c.samples_seen.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let sess = *c.session.lock().unwrap();
                    let hr = com_call_slot(sess as *mut c_void, 10, 0, 0, 0);
                    *c.pause_hr.lock().unwrap() = Some(hr);
                }
                S_OK
            }
            unsafe extern "win64" fn rcpf_on_shutdown(_this: usize) -> HRESULT {
                S_OK
            }
            static RCPF_VTBL: OnceLock<[usize; 11]> = OnceLock::new();
            let vtbl = RCPF_VTBL.get_or_init(|| {
                register_vtable([
                    rcpf_qi as *const () as usize,
                    rcpf_add_ref as *const () as usize,
                    rcpf_release as *const () as usize,
                    rgcb_noop2 as *const () as usize,
                    rgcb_noop1 as *const () as usize,
                    rgcb_noop1 as *const () as usize,
                    rgcb_noop1 as *const () as usize,
                    rgcb_noop_rate as *const () as usize,
                    rgcb_noop_clk as *const () as usize,
                    rcpf_on_process as *const () as usize,
                    rcpf_on_shutdown as *const () as usize,
                ])
            });
            let cb_raw = Box::into_raw(Box::new(ReentrantClockPauseFailCb {
                vtbl: vtbl.as_ptr(),
                refs: AtomicU32::new(1),
                session: Mutex::new(0),
                pause_hr: Mutex::new(None),
                samples_seen: AtomicU32::new(0),
            }));
            let cb = cb_raw as *mut c_void;

            let (topo, src, pd, sd, act) = build_single_stream_topology(
                mt,
                cb,
                vec![
                    make_sample_with_bytes(&[1], 0, 0, 10),
                    make_sample_with_bytes(&[2], 0, 0, 10),
                    make_sample_with_bytes(&[3], 0, 0, 10),
                ],
            );

            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
            *(*cb_raw).session.lock().unwrap() = sess as usize;
            let mut clk: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(sess, 14, (&mut clk as *mut *mut c_void) as u64, 0, 0), S_OK);
            let ts = Box::into_raw(Box::new(PauseFailTs {
                vtbl_ts: vtbl_ts.as_ptr(),
                vtbl_sink: vtbl_sink.as_ptr(),
                refs: AtomicU32::new(1),
                clock_state: AtomicU32::new(2),
                time_100ns: Mutex::new(0),
                pause_hr: AtomicU32::new(E_FAIL as u32),
            }));
            assert_eq!(com_call_slot(clk, 8, ts as u64, 0, 0), S_OK);

            let s_get_ev: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(sess, 3);
            let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(sess, 7);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT = vslot(sess, 9);
            let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

            assert_eq!(s_set_topo(sess, 0, topo), S_OK);
            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

            let mut saw_ended = false;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !saw_ended && std::time::Instant::now() < deadline {
                let mut ev: *mut c_void = std::ptr::null_mut();
                if s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev) == S_OK && !ev.is_null() {
                    let mut met = 0u32;
                    let _ = com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0);
                    com_call_release(ev);
                    assert_ne!(met, ME_SESSION_PAUSED, "failed clock Pause must not emit MESessionPaused");
                    if met == ME_SESSION_ENDED {
                        saw_ended = true;
                    }
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            }
            assert!(saw_ended);
            assert_eq!(*(*cb_raw).pause_hr.lock().unwrap(), Some(E_FAIL));
            assert_eq!((*cb_raw).samples_seen.load(Ordering::SeqCst), 3);

            assert_eq!(s_shutdown(sess), S_OK);
            com_call_release(clk);
            com_call_release(ts as *mut c_void);
            com_call_release(sess);
            for p in [topo, src, pd, sd, act, cb] {
                com_call_release(p);
            }
        }

        com_call_release(mt);
    }
}

#[test]
fn media_session_propagates_sink_set_presentation_clock_failure_on_set_and_promote() {
    unsafe {
        // Custom IMFMediaSink + IMFStreamSink whose SetPresentationClock returns E_FAIL.
        #[repr(C)]
        struct RejectClockStreamSink {
            vtbl: *const usize,
            refs: AtomicU32,
            parent: usize,
            eq: usize,
        }
        impl Drop for RejectClockStreamSink {
            fn drop(&mut self) {
                if self.eq != 0 {
                    unsafe { com_call_release(self.eq as *mut c_void) };
                }
            }
        }
        #[repr(C)]
        struct RejectClockMediaSink {
            vtbl: *const usize,
            refs: AtomicU32,
            stream: usize,
        }
        impl Drop for RejectClockMediaSink {
            fn drop(&mut self) {
                if self.stream != 0 {
                    unsafe { com_call_release(self.stream as *mut c_void) };
                }
            }
        }
        unsafe extern "win64" fn rcss_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            write_null_out(ppv);
            let g = read_guid(riid).unwrap();
            if g == IID_IUnknown || g == IID_IMFMediaEventGenerator || g == IID_IMFStreamSink {
                (&*(this as *const RejectClockStreamSink)).refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe extern "win64" fn rcss_add_ref(this: usize) -> u32 {
            (&*(this as *const RejectClockStreamSink)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn rcss_release(this: usize) -> u32 {
            let s = &*(this as *const RejectClockStreamSink);
            let prev = s.refs.fetch_sub(1, Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(this as *mut RejectClockStreamSink));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn rcss_get_ev(this: usize, f: u32, out: *mut *mut c_void) -> HRESULT {
            com_call_slot((&*(this as *const RejectClockStreamSink)).eq as *mut c_void, 3, f as u64, out as u64, 0)
        }
        unsafe extern "win64" fn rcss_begin_ev(this: usize, cb: *mut c_void, st: *mut c_void) -> HRESULT {
            com_call_slot((&*(this as *const RejectClockStreamSink)).eq as *mut c_void, 4, cb as u64, st as u64, 0)
        }
        unsafe extern "win64" fn rcss_end_ev(this: usize, ar: *mut c_void, out: *mut *mut c_void) -> HRESULT {
            com_call_slot((&*(this as *const RejectClockStreamSink)).eq as *mut c_void, 5, ar as u64, out as u64, 0)
        }
        unsafe extern "win64" fn rcss_queue_ev(
            this: usize,
            met: u32,
            ext: *const Guid,
            hr: HRESULT,
            pv: *const u8,
        ) -> HRESULT {
            com_call_slot_raw(
                (&*(this as *const RejectClockStreamSink)).eq as *mut c_void,
                7,
                &[met as u64, ext as u64, hr as u32 as u64, pv as u64],
            )
            .unwrap() as HRESULT
        }
        unsafe extern "win64" fn rcss_get_sink(this: usize, out: *mut *mut c_void) -> HRESULT {
            let p = (&*(this as *const RejectClockStreamSink)).parent as *mut c_void;
            com_call_add_ref(p);
            std::ptr::write_unaligned(out, p);
            S_OK
        }
        unsafe extern "win64" fn rcss_get_id(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 0);
            S_OK
        }
        unsafe extern "win64" fn rcss_get_mth(_this: usize, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            E_FAIL
        }
        unsafe extern "win64" fn rcss_process(_this: usize, _s: *mut c_void) -> HRESULT {
            S_OK
        }
        unsafe extern "win64" fn rcss_marker(_this: usize, _t: u32, _m: *const u8, _c: *const u8) -> HRESULT {
            S_OK
        }
        unsafe extern "win64" fn rcss_flush(_this: usize) -> HRESULT {
            S_OK
        }

        unsafe extern "win64" fn rcms_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            write_null_out(ppv);
            let g = read_guid(riid).unwrap();
            if g == IID_IUnknown || g == IID_IMFMediaSink {
                (&*(this as *const RejectClockMediaSink)).refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe extern "win64" fn rcms_add_ref(this: usize) -> u32 {
            (&*(this as *const RejectClockMediaSink)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn rcms_release(this: usize) -> u32 {
            let s = &*(this as *const RejectClockMediaSink);
            let prev = s.refs.fetch_sub(1, Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(this as *mut RejectClockMediaSink));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn rcms_get_chars(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, MEDIASINK_FIXED_STREAMS);
            S_OK
        }
        unsafe extern "win64" fn rcms_add_ss(_this: usize, _id: u32, _mt: *mut c_void, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            MF_E_STREAMSINKS_FIXED
        }
        unsafe extern "win64" fn rcms_rem_ss(_this: usize, _id: u32) -> HRESULT {
            MF_E_STREAMSINKS_FIXED
        }
        unsafe extern "win64" fn rcms_get_cnt(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 1);
            S_OK
        }
        unsafe extern "win64" fn rcms_get_by_idx(this: usize, idx: u32, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            if idx != 0 {
                return MF_E_INVALIDINDEX;
            }
            let s = (&*(this as *const RejectClockMediaSink)).stream as *mut c_void;
            com_call_add_ref(s);
            std::ptr::write_unaligned(out, s);
            S_OK
        }
        unsafe extern "win64" fn rcms_get_by_id(this: usize, id: u32, out: *mut *mut c_void) -> HRESULT {
            rcms_get_by_idx(this, id, out)
        }
        unsafe extern "win64" fn rcms_set_clk(_this: usize, _clk: *mut c_void) -> HRESULT {
            E_FAIL
        }
        unsafe extern "win64" fn rcms_get_clk(_this: usize, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            MF_E_NO_CLOCK
        }
        unsafe extern "win64" fn rcms_shutdown(_this: usize) -> HRESULT {
            S_OK
        }

        static RCSS_VTBL: OnceLock<[usize; 13]> = OnceLock::new();
        static RCMS_VTBL: OnceLock<[usize; 12]> = OnceLock::new();
        let rcss_v = RCSS_VTBL.get_or_init(|| {
            register_vtable([
                rcss_qi as *const () as usize,
                rcss_add_ref as *const () as usize,
                rcss_release as *const () as usize,
                rcss_get_ev as *const () as usize,
                rcss_begin_ev as *const () as usize,
                rcss_end_ev as *const () as usize,
                rcss_queue_ev as *const () as usize,
                rcss_get_sink as *const () as usize,
                rcss_get_id as *const () as usize,
                rcss_get_mth as *const () as usize,
                rcss_process as *const () as usize,
                rcss_marker as *const () as usize,
                rcss_flush as *const () as usize,
            ])
        });
        let rcms_v = RCMS_VTBL.get_or_init(|| {
            register_vtable([
                rcms_qi as *const () as usize,
                rcms_add_ref as *const () as usize,
                rcms_release as *const () as usize,
                rcms_get_chars as *const () as usize,
                rcms_add_ss as *const () as usize,
                rcms_rem_ss as *const () as usize,
                rcms_get_cnt as *const () as usize,
                rcms_get_by_idx as *const () as usize,
                rcms_get_by_id as *const () as usize,
                rcms_set_clk as *const () as usize,
                rcms_get_clk as *const () as usize,
                rcms_shutdown as *const () as usize,
            ])
        });

        let make_reject_sink = || -> *mut c_void {
            let mut eq: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateEventQueue(&mut eq), S_OK);
            let stream = Box::into_raw(Box::new(RejectClockStreamSink {
                vtbl: rcss_v.as_ptr(),
                refs: AtomicU32::new(1),
                parent: 0,
                eq: eq as usize,
            }));
            let sink = Box::into_raw(Box::new(RejectClockMediaSink {
                vtbl: rcms_v.as_ptr(),
                refs: AtomicU32::new(1),
                stream: stream as usize,
            }));
            (*stream).parent = sink as usize;
            sink as *mut c_void
        };

        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);
        let pv_empty = [0u8; 24];

        let make_bad_sink_topo = || {
            let bad_sink = make_reject_sink();
            let (src, pd, sd) = make_test_media_source(
                mt,
                vec![make_sample_with_bytes(&[0xBB], 0, 0, 10)],
            );
            let mut src_node: *mut c_void = std::ptr::null_mut();
            let mut out_node: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &mut src_node), S_OK);
            assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut out_node), S_OK);
            assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_SOURCE as *const Guid) as u64, src as u64, 0), S_OK);
            assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_PRESENTATION_DESCRIPTOR as *const Guid) as u64, pd as u64, 0), S_OK);
            assert_eq!(com_call_slot(src_node, 27, (&MF_TOPONODE_STREAM_DESCRIPTOR as *const Guid) as u64, sd as u64, 0), S_OK);
            assert_eq!(com_call_slot(out_node, 33, bad_sink as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(src_node, 40, 0, out_node as u64, 0), S_OK);
            let mut topo: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateTopology(&mut topo), S_OK);
            assert_eq!(com_call_slot(topo, 34, src_node as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(topo, 34, out_node as u64, 0, 0), S_OK);
            com_call_release(src_node);
            com_call_release(out_node);
            (topo, src, pd, sd, bad_sink)
        };

        // 1. SetTopology on a topology whose sink rejects SetPresentationClock:
        //    returns E_FAIL, emits MESessionTopologySet with E_FAIL (no READY), and leaves no
        //    active current topology so Start() fails honestly with MF_E_INVALIDREQUEST.
        {
            let (bad_topo, src, pd, sd, bad_sink) = make_bad_sink_topo();
            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
            let s_get_ev: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(sess, 3);
            let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(sess, 7);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT = vslot(sess, 9);
            let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);
            let s_get_full: unsafe extern "win64" fn(*mut c_void, u32, u64, *mut *mut c_void) -> HRESULT =
                vslot(sess, 16);

            assert_eq!(s_set_topo(sess, 0, bad_topo), E_FAIL);
            let mut ev: *mut c_void = std::ptr::null_mut();
            assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), S_OK);
            let mut met = 0u32;
            let mut ev_hr: HRESULT = S_OK;
            assert_eq!(com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(ev, 35, (&mut ev_hr as *mut HRESULT) as u64, 0, 0), S_OK);
            assert_eq!(met, ME_SESSION_TOPOLOGY_SET);
            assert_eq!(ev_hr, E_FAIL);
            com_call_release(ev);
            assert_eq!(
                s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev),
                crate::misc::mfplat::MF_E_NO_EVENTS_AVAILABLE,
                "must not emit MF_TOPOSTATUS_READY when sink rejects SetPresentationClock"
            );
            let mut cur_t: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                s_get_full(sess, MFSESSION_GETFULLTOPOLOGY_CURRENT, 0, &mut cur_t),
                MF_E_INVALIDREQUEST
            );
            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), MF_E_INVALIDREQUEST);

            assert_eq!(s_shutdown(sess), S_OK);
            com_call_release(sess);
            for p in [bad_topo, src, pd, sd, bad_sink] {
                com_call_release(p);
            }
        }

        // 2. Queued topology promotion whose sink rejects SetPresentationClock:
        //    emits MEError(E_FAIL), never starts topo2's source, never announces READY or ENDED,
        //    and transitions session out of Started.
        {
            let (cb1, _log1) = make_grabber_callback();
            let (topo1, src1, pd1, sd1, act1) = build_single_stream_topology(
                mt,
                cb1,
                vec![make_sample_with_bytes(&[0x11], 0, 0, 10)],
            );
            let (topo2, src2, pd2, sd2, bad_sink2) = make_bad_sink_topo();

            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
            let s_get_ev: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(sess, 3);
            let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(sess, 7);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT = vslot(sess, 9);
            let s_pause: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 10);
            let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

            assert_eq!(s_set_topo(sess, 0, topo1), S_OK);
            assert_eq!(s_set_topo(sess, 0, topo2), S_OK);
            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

            let mut saw_err: Option<HRESULT> = None;
            let mut ready_count = 0u32;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while saw_err.is_none() && std::time::Instant::now() < deadline {
                let mut ev: *mut c_void = std::ptr::null_mut();
                if s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev) == S_OK && !ev.is_null() {
                    let mut met = 0u32;
                    let mut ev_hr: HRESULT = S_OK;
                    let _ = com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0);
                    let _ = com_call_slot(ev, 35, (&mut ev_hr as *mut HRESULT) as u64, 0, 0);
                    if met == ME_SESSION_TOPOLOGY_STATUS {
                        let mut ts = 0u32;
                        if com_call_slot(
                            ev,
                            7,
                            (&MF_EVENT_TOPOLOGY_STATUS as *const Guid) as u64,
                            (&mut ts as *mut u32) as u64,
                            0,
                        ) == S_OK
                            && ts == MF_TOPOSTATUS_READY
                        {
                            ready_count += 1;
                        }
                    }
                    com_call_release(ev);
                    assert_ne!(met, ME_SESSION_ENDED);
                    if met == ME_ERROR {
                        saw_err = Some(ev_hr);
                    }
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            }
            assert_eq!(saw_err, Some(E_FAIL));
            assert_eq!(ready_count, 1, "only topo1 should have emitted MF_TOPOSTATUS_READY");
            assert_eq!(
                (*(src2 as *const TestMediaSource)).starts.load(Ordering::Acquire),
                0,
                "topo2 source must never start when sink rejects SetPresentationClock"
            );
            assert_eq!(s_pause(sess), MF_E_INVALID_STATE_TRANSITION);

            assert_eq!(s_shutdown(sess), S_OK);
            com_call_release(sess);
            for p in [
                topo1, src1, pd1, sd1, act1, cb1,
                topo2, src2, pd2, sd2, bad_sink2,
            ] {
                com_call_release(p);
            }
        }

        com_call_release(mt);
    }
}

#[test]
fn media_session_immediate_replacement_flushes_reused_stream_sink() {
    unsafe {
        #[repr(C)]
        struct FlushTestTs {
            vtbl_ts: *const usize,
            vtbl_sink: *const usize,
            refs: AtomicU32,
            state: Mutex<(u32, i64)>,
        }
        const FTT_SINK_OFF: usize = std::mem::offset_of!(FlushTestTs, vtbl_sink);
        unsafe fn ftt_qi_inner(obj: &FlushTestTs, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            write_null_out(ppv);
            let g = read_guid(riid).unwrap();
            let base = obj as *const FlushTestTs as usize;
            if g == IID_IUnknown || g == IID_IMFClock || g == IID_IMFPresentationTimeSource {
                obj.refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, base as *mut c_void);
                return S_OK;
            }
            if g == IID_IMFClockStateSink {
                obj.refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, (base + FTT_SINK_OFF) as *mut c_void);
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe fn ftt_rel_inner(base: *mut FlushTestTs) -> u32 {
            let prev = (*base).refs.fetch_sub(1, Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(base));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn ftt_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            ftt_qi_inner(&*(this as *const FlushTestTs), riid, ppv)
        }
        unsafe extern "win64" fn ftt_add_ref(this: usize) -> u32 {
            (&*(this as *const FlushTestTs)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn ftt_release(this: usize) -> u32 {
            ftt_rel_inner(this as *mut FlushTestTs)
        }
        unsafe extern "win64" fn ftt_get_chars(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 0x2); // MFCLOCK_CHARACTERISTICS_FLAG_FREQUENCY_10MHZ
            S_OK
        }
        unsafe extern "win64" fn ftt_get_corr(this: usize, _r: u32, pt: *mut i64, ps: *mut i64) -> HRESULT {
            let g = (&*(this as *const FlushTestTs)).state.lock().unwrap();
            std::ptr::write_unaligned(pt, g.1);
            std::ptr::write_unaligned(ps, g.1);
            S_OK
        }
        unsafe extern "win64" fn ftt_get_cont(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 0);
            S_OK
        }
        unsafe extern "win64" fn ftt_get_state(this: usize, _r: u32, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, (&*(this as *const FlushTestTs)).state.lock().unwrap().0);
            S_OK
        }
        unsafe extern "win64" fn ftt_get_props(_this: usize, out: *mut u8) -> HRESULT {
            std::ptr::write_bytes(out, 0, 48);
            std::ptr::write_unaligned(out.add(32) as *mut u64, 10_000_000);
            S_OK
        }
        unsafe extern "win64" fn ftt_get_under(_this: usize, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            MF_E_NO_CLOCK
        }
        unsafe extern "win64" fn ftts_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            ftt_qi_inner(&*((this - FTT_SINK_OFF) as *const FlushTestTs), riid, ppv)
        }
        unsafe extern "win64" fn ftts_add_ref(this: usize) -> u32 {
            (&*((this - FTT_SINK_OFF) as *const FlushTestTs)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn ftts_release(this: usize) -> u32 {
            ftt_rel_inner((this - FTT_SINK_OFF) as *mut FlushTestTs)
        }
        unsafe extern "win64" fn ftts_on_start(this: usize, _sys: i64, off: i64) -> HRESULT {
            let mut g = (&*((this - FTT_SINK_OFF) as *const FlushTestTs)).state.lock().unwrap();
            g.0 = 1;
            g.1 = off;
            S_OK
        }
        unsafe extern "win64" fn ftts_on_stop(this: usize, _sys: i64) -> HRESULT {
            let mut g = (&*((this - FTT_SINK_OFF) as *const FlushTestTs)).state.lock().unwrap();
            g.0 = 2;
            g.1 = 0;
            S_OK
        }
        unsafe extern "win64" fn ftts_on_pause(this: usize, _sys: i64) -> HRESULT {
            (&*((this - FTT_SINK_OFF) as *const FlushTestTs)).state.lock().unwrap().0 = 3;
            S_OK
        }
        unsafe extern "win64" fn ftts_on_restart(this: usize, _sys: i64) -> HRESULT {
            (&*((this - FTT_SINK_OFF) as *const FlushTestTs)).state.lock().unwrap().0 = 1;
            S_OK
        }
        unsafe extern "win64" fn ftts_on_rate(_this: usize, _sys: i64, _r: f32) -> HRESULT {
            S_OK
        }
        static FTT_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
        static FTTS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        let vtbl_ts = FTT_VTBL.get_or_init(|| {
            register_vtable([
                ftt_qi as *const () as usize,
                ftt_add_ref as *const () as usize,
                ftt_release as *const () as usize,
                ftt_get_chars as *const () as usize,
                ftt_get_corr as *const () as usize,
                ftt_get_cont as *const () as usize,
                ftt_get_state as *const () as usize,
                ftt_get_props as *const () as usize,
                ftt_get_under as *const () as usize,
            ])
        });
        let vtbl_sink = FTTS_VTBL.get_or_init(|| {
            register_vtable([
                ftts_qi as *const () as usize,
                ftts_add_ref as *const () as usize,
                ftts_release as *const () as usize,
                ftts_on_start as *const () as usize,
                ftts_on_stop as *const () as usize,
                ftts_on_pause as *const () as usize,
                ftts_on_restart as *const () as usize,
                ftts_on_rate as *const () as usize,
            ])
        });

        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);

        // One shared SampleGrabberSinkActivate reused across topo1 and immediate replacement topo2.
        let (cb, log) = make_grabber_callback();
        let mut shared_act: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateSampleGrabberSinkActivate(mt, cb, &mut shared_act), S_OK);

        // topo1 has a far-future sample (t = 50_000_000 = 5s) that queues in the clock scheduler;
        // topo2 has an immediate sample (t = 0) that must play right away once topo1 is replaced!
        let (topo1, src1, pd1, sd1) = build_topology_with_existing_activate(
            mt,
            shared_act,
            vec![make_sample_with_bytes(&[0xA1], 0, 50_000_000, 100_000)],
        );
        let (topo2, src2, pd2, sd2) = build_topology_with_existing_activate(
            mt,
            shared_act,
            vec![make_sample_with_bytes(&[0xB2], 0, 0, 100_000)],
        );

        let mut sess: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
        let mut clk: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_slot(sess, 14, (&mut clk as *mut *mut c_void) as u64, 0, 0), S_OK);
        let ts = Box::into_raw(Box::new(FlushTestTs {
            vtbl_ts: vtbl_ts.as_ptr(),
            vtbl_sink: vtbl_sink.as_ptr(),
            refs: AtomicU32::new(1),
            state: Mutex::new((2, 0)),
        }));
        assert_eq!(com_call_slot(clk, 8, ts as u64, 0, 0), S_OK);

        let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(sess, 7);
        let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT = vslot(sess, 9);
        let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

        let pv_empty = [0u8; 24];
        assert_eq!(s_set_topo(sess, 0, topo1), S_OK);
        assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

        // Give topo1's pump time to pull [0xA1] from src1 and enqueue it into the shared sink's
        // clock scheduler (clock is frozen at 0, so [0xA1] stays queued). Also queue MEEndOfStream
        // on topo1's stream so topo1's pump places an active EOS marker behind [0xA1] in the shared
        // sink — flushing it on immediate replacement emits MEStreamSinkMarker(E_ABORT) which the
        // replacement pump must ignore rather than treating as a fatal error!
        std::thread::sleep(std::time::Duration::from_millis(20));
        let topo1_stream = (*(src1 as *const TestMediaSource)).stream as *mut c_void;
        assert_eq!(
            com_call_slot_raw(
                topo1_stream,
                6, // IMFMediaEventGenerator::QueueEvent
                &[
                    ME_END_OF_STREAM as u64,
                    (&Guid::ZERO as *const Guid) as u64,
                    S_OK as u32 as u64,
                    0,
                ],
            )
            .unwrap() as HRESULT,
            S_OK
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(log.0.lock().unwrap().samples.len(), 0);

        // Immediately replace topo1 with topo2 sharing the exact same sink: must flush [0xA1]
        // and its queued EOS marker without shutting down the shared sink or failing topo2 on the
        // retired E_ABORT marker, then immediately deliver [0xB2] at t = 0 to MESessionEnded!
        assert_eq!(s_set_topo(sess, MFSESSION_SETTOPOLOGY_IMMEDIATE, topo2), S_OK);
        let s_get_ev: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            vslot(sess, 3);
        let mut saw_ended = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !saw_ended && std::time::Instant::now() < deadline {
            let mut ev: *mut c_void = std::ptr::null_mut();
            if s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev) == S_OK && !ev.is_null() {
                let mut met = 0u32;
                let _ = com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0);
                com_call_release(ev);
                assert_ne!(
                    met, ME_ERROR,
                    "retired presentation's E_ABORT marker must not fail replacement topology"
                );
                if met == ME_SESSION_ENDED {
                    saw_ended = true;
                }
            } else {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        assert!(saw_ended, "expected MESessionEnded for replacement topology");

        // Even after advancing clock past 50_000_000, flushed sample [0xA1] must NEVER fire!
        (*ts).state.lock().unwrap().1 = 60_000_000;
        std::thread::sleep(std::time::Duration::from_millis(20));
        {
            let g = log.0.lock().unwrap();
            assert_eq!(g.shutdown, 0, "reused sink must stay alive after immediate replacement");
            let payloads: Vec<Vec<u8>> = g.samples.iter().map(|s| s.4.clone()).collect();
            assert_eq!(
                payloads,
                vec![vec![0xB2]],
                "stale future sample [0xA1] must be flushed on immediate topology replacement"
            );
        }

        assert_eq!(s_shutdown(sess), S_OK);
        com_call_release(clk);
        com_call_release(ts as *mut c_void);
        com_call_release(sess);
        for p in [
            topo1, src1, pd1, sd1,
            topo2, src2, pd2, sd2,
            shared_act, cb, mt,
        ] {
            com_call_release(p);
        }
    }
}

#[test]
fn media_session_preserves_pending_eos_marker_across_pause_and_resume() {
    unsafe {
        #[repr(C)]
        struct PauseResumeTs {
            vtbl_ts: *const usize,
            vtbl_sink: *const usize,
            refs: AtomicU32,
            state: Mutex<(u32, i64)>,
        }
        const PRT_SINK_OFF: usize = std::mem::offset_of!(PauseResumeTs, vtbl_sink);
        unsafe fn prt_qi_inner(obj: &PauseResumeTs, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            write_null_out(ppv);
            let g = read_guid(riid).unwrap();
            let base = obj as *const PauseResumeTs as usize;
            if g == IID_IUnknown || g == IID_IMFClock || g == IID_IMFPresentationTimeSource {
                obj.refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, base as *mut c_void);
                return S_OK;
            }
            if g == IID_IMFClockStateSink {
                obj.refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, (base + PRT_SINK_OFF) as *mut c_void);
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe fn prt_rel_inner(base: *mut PauseResumeTs) -> u32 {
            let prev = (*base).refs.fetch_sub(1, Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(base));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn prt_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            prt_qi_inner(&*(this as *const PauseResumeTs), riid, ppv)
        }
        unsafe extern "win64" fn prt_add_ref(this: usize) -> u32 {
            (&*(this as *const PauseResumeTs)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn prt_release(this: usize) -> u32 {
            prt_rel_inner(this as *mut PauseResumeTs)
        }
        unsafe extern "win64" fn prt_get_chars(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 0x2); // MFCLOCK_CHARACTERISTICS_FLAG_FREQUENCY_10MHZ
            S_OK
        }
        unsafe extern "win64" fn prt_get_corr(this: usize, _r: u32, pt: *mut i64, ps: *mut i64) -> HRESULT {
            let g = (&*(this as *const PauseResumeTs)).state.lock().unwrap();
            std::ptr::write_unaligned(pt, g.1);
            std::ptr::write_unaligned(ps, g.1);
            S_OK
        }
        unsafe extern "win64" fn prt_get_cont(_this: usize, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 0);
            S_OK
        }
        unsafe extern "win64" fn prt_get_state(this: usize, _r: u32, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, (&*(this as *const PauseResumeTs)).state.lock().unwrap().0);
            S_OK
        }
        unsafe extern "win64" fn prt_get_props(_this: usize, out: *mut u8) -> HRESULT {
            std::ptr::write_bytes(out, 0, 48);
            std::ptr::write_unaligned(out.add(32) as *mut u64, 10_000_000);
            S_OK
        }
        unsafe extern "win64" fn prt_get_under(_this: usize, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            MF_E_NO_CLOCK
        }
        unsafe extern "win64" fn prts_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            prt_qi_inner(&*((this - PRT_SINK_OFF) as *const PauseResumeTs), riid, ppv)
        }
        unsafe extern "win64" fn prts_add_ref(this: usize) -> u32 {
            (&*((this - PRT_SINK_OFF) as *const PauseResumeTs)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn prts_release(this: usize) -> u32 {
            prt_rel_inner((this - PRT_SINK_OFF) as *mut PauseResumeTs)
        }
        unsafe extern "win64" fn prts_on_start(this: usize, _sys: i64, off: i64) -> HRESULT {
            let mut g = (&*((this - PRT_SINK_OFF) as *const PauseResumeTs)).state.lock().unwrap();
            g.0 = 1;
            g.1 = off;
            S_OK
        }
        unsafe extern "win64" fn prts_on_stop(this: usize, _sys: i64) -> HRESULT {
            let mut g = (&*((this - PRT_SINK_OFF) as *const PauseResumeTs)).state.lock().unwrap();
            g.0 = 2;
            g.1 = 0;
            S_OK
        }
        unsafe extern "win64" fn prts_on_pause(this: usize, _sys: i64) -> HRESULT {
            (&*((this - PRT_SINK_OFF) as *const PauseResumeTs)).state.lock().unwrap().0 = 3;
            S_OK
        }
        unsafe extern "win64" fn prts_on_restart(this: usize, _sys: i64) -> HRESULT {
            (&*((this - PRT_SINK_OFF) as *const PauseResumeTs)).state.lock().unwrap().0 = 1;
            S_OK
        }
        unsafe extern "win64" fn prts_on_rate(_this: usize, _sys: i64, _r: f32) -> HRESULT {
            S_OK
        }
        static PRT_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
        static PRTS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        let vtbl_ts = PRT_VTBL.get_or_init(|| {
            register_vtable([
                prt_qi as *const () as usize,
                prt_add_ref as *const () as usize,
                prt_release as *const () as usize,
                prt_get_chars as *const () as usize,
                prt_get_corr as *const () as usize,
                prt_get_cont as *const () as usize,
                prt_get_state as *const () as usize,
                prt_get_props as *const () as usize,
                prt_get_under as *const () as usize,
            ])
        });
        let vtbl_sink = PRTS_VTBL.get_or_init(|| {
            register_vtable([
                prts_qi as *const () as usize,
                prts_add_ref as *const () as usize,
                prts_release as *const () as usize,
                prts_on_start as *const () as usize,
                prts_on_stop as *const () as usize,
                prts_on_pause as *const () as usize,
                prts_on_restart as *const () as usize,
                prts_on_rate as *const () as usize,
            ])
        });

        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);

        let (cb1, log1) = make_grabber_callback();
        let (cb2, log2) = make_grabber_callback();
        let (topo1, src1, pd1, sd1, act1) = build_single_stream_topology(
            mt,
            cb1,
            vec![make_sample_with_bytes(&[0xE1], 0, 500_000, 100_000)],
        );
        let (topo2, src2, pd2, sd2, act2) = build_single_stream_topology(
            mt,
            cb2,
            vec![make_sample_with_bytes(&[0xE2], 0, 0, 100_000)],
        );

        let mut sess: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
        let mut clk: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_slot(sess, 14, (&mut clk as *mut *mut c_void) as u64, 0, 0), S_OK);
        let ts = Box::into_raw(Box::new(PauseResumeTs {
            vtbl_ts: vtbl_ts.as_ptr(),
            vtbl_sink: vtbl_sink.as_ptr(),
            refs: AtomicU32::new(1),
            state: Mutex::new((2, 0)),
        }));
        assert_eq!(com_call_slot(clk, 8, ts as u64, 0, 0), S_OK);

        let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(sess, 7);
        let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT = vslot(sess, 9);
        let s_pause: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 10);
        let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

        let pv_empty = [0u8; 24];
        assert_eq!(s_set_topo(sess, 0, topo1), S_OK);
        assert_eq!(s_set_topo(sess, 0, topo2), S_OK);
        assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

        // Let topo1 enqueue its scheduled sample [0xE1] (t = 500_000) into the sample grabber,
        // then emit MEEndOfStream so the pump places its EOS marker behind [0xE1] in the sink.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let topo1_stream = (*(src1 as *const TestMediaSource)).stream as *mut c_void;
        assert_eq!(
            com_call_slot_raw(
                topo1_stream,
                6,
                &[
                    ME_END_OF_STREAM as u64,
                    (&Guid::ZERO as *const Guid) as u64,
                    S_OK as u32 as u64,
                    0,
                ],
            )
            .unwrap() as HRESULT,
            S_OK
        );
        std::thread::sleep(std::time::Duration::from_millis(20));

        // Pause AFTER source EOS & marker placement while [0xE1] is still queued in the sink.
        assert_eq!(s_pause(sess), S_OK);
        wait_for_session_event(sess, ME_SESSION_PAUSED);
        assert_eq!(log1.0.lock().unwrap().samples.len(), 0);
        assert_eq!(log2.0.lock().unwrap().started, 0);

        // Resume with VT_EMPTY and advance clock to 500_000: resumed pump MUST recognize the
        // preserved EOS marker cookie after [0xE1] fires, promote topo2, deliver [0xE2], and end!
        assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);
        (*ts).state.lock().unwrap().1 = 500_000;
        wait_for_session_event(sess, ME_SESSION_ENDED);

        {
            let g1 = log1.0.lock().unwrap();
            assert_eq!(g1.samples.len(), 1);
            assert_eq!(g1.samples[0].4, vec![0xE1]);
        }
        {
            let g2 = log2.0.lock().unwrap();
            assert_eq!(g2.samples.len(), 1);
            assert_eq!(g2.samples[0].4, vec![0xE2]);
        }

        assert_eq!(s_shutdown(sess), S_OK);
        com_call_release(clk);
        com_call_release(ts as *mut c_void);
        com_call_release(sess);
        for p in [
            topo1, src1, pd1, sd1, act1, cb1,
            topo2, src2, pd2, sd2, act2, cb2,
        ] {
            com_call_release(p);
        }

        // Case 2: Calling Start(VT_EMPTY) in-place while ALREADY Started (no Pause) after
        // source EOS and EOS-marker placement must likewise preserve the pending drain state,
        // deliver [0xF1], recognize the marker, promote topo2, deliver [0xF2], and end cleanly.
        {
            let (cb1, log1) = make_grabber_callback();
            let (cb2, log2) = make_grabber_callback();
            let (topo1, src1, pd1, sd1, act1) = build_single_stream_topology(
                mt,
                cb1,
                vec![make_sample_with_bytes(&[0xF1], 0, 500_000, 100_000)],
            );
            let (topo2, src2, pd2, sd2, act2) = build_single_stream_topology(
                mt,
                cb2,
                vec![make_sample_with_bytes(&[0xF2], 0, 0, 100_000)],
            );

            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
            let mut clk: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(sess, 14, (&mut clk as *mut *mut c_void) as u64, 0, 0), S_OK);
            let ts = Box::into_raw(Box::new(PauseResumeTs {
                vtbl_ts: vtbl_ts.as_ptr(),
                vtbl_sink: vtbl_sink.as_ptr(),
                refs: AtomicU32::new(1),
                state: Mutex::new((2, 0)),
            }));
            assert_eq!(com_call_slot(clk, 8, ts as u64, 0, 0), S_OK);

            let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
                vslot(sess, 7);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT =
                vslot(sess, 9);
            let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

            assert_eq!(s_set_topo(sess, 0, topo1), S_OK);
            assert_eq!(s_set_topo(sess, 0, topo2), S_OK);
            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

            std::thread::sleep(std::time::Duration::from_millis(20));
            let topo1_stream = (*(src1 as *const TestMediaSource)).stream as *mut c_void;
            assert_eq!(
                com_call_slot_raw(
                    topo1_stream,
                    6,
                    &[
                        ME_END_OF_STREAM as u64,
                        (&Guid::ZERO as *const Guid) as u64,
                        S_OK as u32 as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            assert_eq!(log1.0.lock().unwrap().samples.len(), 0);
            assert_eq!(log2.0.lock().unwrap().started, 0);

            // In-place Start(VT_EMPTY) while still Started (clock advances to 200_000 first so
            // we also verify live position is preserved across the current-position restart).
            (*ts).state.lock().unwrap().1 = 200_000;
            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);
            assert_eq!(log1.0.lock().unwrap().samples.len(), 0);

            (*ts).state.lock().unwrap().1 = 500_000;
            wait_for_session_event(sess, ME_SESSION_ENDED);

            {
                let g1 = log1.0.lock().unwrap();
                assert_eq!(g1.samples.len(), 1);
                assert_eq!(g1.samples[0].4, vec![0xF1]);
            }
            {
                let g2 = log2.0.lock().unwrap();
                assert_eq!(g2.samples.len(), 1);
                assert_eq!(g2.samples[0].4, vec![0xF2]);
            }

            assert_eq!(s_shutdown(sess), S_OK);
            com_call_release(clk);
            com_call_release(ts as *mut c_void);
            com_call_release(sess);
            for p in [
                topo1, src1, pd1, sd1, act1, cb1,
                topo2, src2, pd2, sd2, act2, cb2,
            ] {
                com_call_release(p);
            }
        }

        com_call_release(mt);
    }
}

#[test]
fn sample_grabber_preserves_i64_max_sentinel_for_missing_time_and_duration() {
    unsafe {
        let make_optional_timing_sample =
            |bytes: &[u8], time: Option<i64>, dur: Option<i64>| -> *mut c_void {
                let mut sample: *mut c_void = std::ptr::null_mut();
                let mut buf: *mut c_void = std::ptr::null_mut();
                assert_eq!(MFCreateSample(&mut sample), S_OK);
                assert_eq!(MFCreateMemoryBuffer(bytes.len().max(1) as u32, &mut buf), S_OK);
                let mut raw_ptr: *mut u8 = std::ptr::null_mut();
                assert_eq!(
                    com_call_slot(buf, 3, (&mut raw_ptr as *mut *mut u8) as u64, 0, 0),
                    S_OK
                );
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), raw_ptr, bytes.len());
                assert_eq!(com_call_slot(buf, 4, 0, 0, 0), S_OK);
                assert_eq!(com_call_slot(buf, 6, bytes.len() as u64, 0, 0), S_OK);
                if let Some(t) = time {
                    assert_eq!(com_call_slot(sample, 36, t as u64, 0, 0), S_OK);
                }
                if let Some(d) = dur {
                    assert_eq!(com_call_slot(sample, 38, d as u64, 0, 0), S_OK);
                }
                assert_eq!(com_call_slot(sample, 42, buf as u64, 0, 0), S_OK);
                com_call_release(buf);
                sample
            };

        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);

        let (cb, log) = make_grabber_callback();
        let mut act: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateSampleGrabberSinkActivate(mt, cb, &mut act), S_OK);

        let mut sink: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            com_call_slot(
                act,
                33,
                (&IID_IMFMediaSink as *const Guid) as u64,
                (&mut sink as *mut *mut c_void) as u64,
                0,
            ),
            S_OK
        );
        let mut ssink: *mut c_void = std::ptr::null_mut();
        // IMFMediaSink::GetStreamSinkByIndex is slot 7.
        assert_eq!(
            com_call_slot(sink, 7, 0, (&mut ssink as *mut *mut c_void) as u64, 0),
            S_OK
        );

        // Attach a real presentation clock so we cover both immediate and scheduled paths.
        let mut sess: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
        let mut clk_base: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            com_call_slot(sess, 14, (&mut clk_base as *mut *mut c_void) as u64, 0, 0),
            S_OK
        );
        let mut clk: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(clk_base, &IID_IMFPresentationClock, &mut clk), S_OK);
        com_call_release(clk_base);
        // IMFMediaSink::SetPresentationClock is slot 9.
        assert_eq!(com_call_slot(sink, 9, clk as u64, 0, 0), S_OK);
        // IMFPresentationClock::Start is slot 13.
        assert_eq!(com_call_slot(clk, 13, 0, 0, 0), S_OK);

        // 1. Immediate delivery with absent timestamp & absent duration -> both i64::MAX.
        let s1 = make_optional_timing_sample(&[0xA1], None, None);
        assert_eq!(com_call_slot(ssink, 10, s1 as u64, 0, 0), S_OK);
        com_call_release(s1);

        // 2. Immediate delivery with explicit 0 timestamp & explicit 0 duration -> both 0.
        let s2 = make_optional_timing_sample(&[0xA2], Some(0), Some(0));
        assert_eq!(com_call_slot(ssink, 10, s2 as u64, 0, 0), S_OK);
        com_call_release(s2);

        // 3. Scheduled (clock-delayed) delivery with future timestamp & absent duration ->
        //    preserves i64::MAX duration across the background scheduler queue.
        let future_ts = 250_000i64; // 25ms
        let s3 = make_optional_timing_sample(&[0xA3], Some(future_ts), None);
        assert_eq!(com_call_slot(ssink, 10, s3 as u64, 0, 0), S_OK);
        com_call_release(s3);

        {
            let (m, cv) = &*log;
            let mut g = m.lock().unwrap();
            let dl = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while g.samples.len() < 3 {
                let rem = dl.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "timed out waiting for scheduled sample 3");
                let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                g = ng;
            }
            assert_eq!(g.samples[0].2, i64::MAX, "missing time must be _I64_MAX");
            assert_eq!(g.samples[0].3, i64::MAX, "missing duration must be _I64_MAX");
            assert_eq!(g.samples[0].4, vec![0xA1]);

            assert_eq!(g.samples[1].2, 0, "explicit 0 time must remain 0");
            assert_eq!(g.samples[1].3, 0, "explicit 0 duration must remain 0");
            assert_eq!(g.samples[1].4, vec![0xA2]);

            assert_eq!(g.samples[2].2, future_ts);
            assert_eq!(
                g.samples[2].3,
                i64::MAX,
                "scheduled sample with missing duration must preserve _I64_MAX"
            );
            assert_eq!(g.samples[2].4, vec![0xA3]);
        }

        // IMFMediaSink::Shutdown is slot 11; IMFMediaSession::Shutdown is slot 13.
        assert_eq!(com_call_slot(sink, 11, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(sess, 13, 0, 0, 0), S_OK);
        for p in [ssink, sink, clk, sess, act, cb, mt] {
            com_call_release(p);
        }
    }
}

#[test]
fn media_session_halts_pump_when_source_emits_fatal_me_error_with_pending_request() {
    unsafe {
        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);

        // Build a 2-source topology where src1 holds its RequestSample pending (never fulfilling
        // it) and emits MEError(E_FAIL) on its source event queue, while src2 also holds requests
        // so the pump would spin forever unless fatal source MEError halts the entire pipeline.
        let (src1, pd1, sd1) = make_test_media_source(mt, vec![]);
        let (src2, pd2, sd2) = make_test_media_source(mt, vec![]);
        let stream1 = (*(src1 as *const TestMediaSource)).stream as *const TestMediaStream;
        let stream2 = (*(src2 as *const TestMediaSource)).stream as *const TestMediaStream;
        (*stream1).hold_requests.store(true, Ordering::Release);
        (*stream2).hold_requests.store(true, Ordering::Release);

        let (cb1, log1) = make_grabber_callback();
        let (cb2, log2) = make_grabber_callback();
        let mut act1: *mut c_void = std::ptr::null_mut();
        let mut act2: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateSampleGrabberSinkActivate(mt, cb1, &mut act1), S_OK);
        assert_eq!(MFCreateSampleGrabberSinkActivate(mt, cb2, &mut act2), S_OK);

        let mut topo: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopology(&mut topo), S_OK);
        let add_pair = |src: *mut c_void, pd: *mut c_void, sd: *mut c_void, act: *mut c_void| {
            let mut snode: *mut c_void = std::ptr::null_mut();
            let mut onode: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &mut snode), S_OK);
            assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut onode), S_OK);
            assert_eq!(
                com_call_slot(snode, 27, (&MF_TOPONODE_SOURCE as *const Guid) as u64, src as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    snode,
                    27,
                    (&MF_TOPONODE_PRESENTATION_DESCRIPTOR as *const Guid) as u64,
                    pd as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    snode,
                    27,
                    (&MF_TOPONODE_STREAM_DESCRIPTOR as *const Guid) as u64,
                    sd as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(com_call_slot(onode, 33, act as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(snode, 40, 0, onode as u64, 0), S_OK);
            assert_eq!(com_call_slot(topo, 34, snode as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(topo, 34, onode as u64, 0, 0), S_OK);
            com_call_release(snode);
            com_call_release(onode);
        };
        add_pair(src1, pd1, sd1, act1);
        add_pair(src2, pd2, sd2, act2);

        let mut sess: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
        let s_get_ev: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            vslot(sess, 3);
        let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
            vslot(sess, 7);
        let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT =
            vslot(sess, 9);
        let s_pause: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 10);
        let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

        let pv_empty = [0u8; 24];
        assert_eq!(s_set_topo(sess, 0, topo), S_OK);
        assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

        // Wait until stream1 has an outstanding pending RequestSample in flight.
        let dl = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while (*stream1).requests.load(Ordering::Acquire) == 0 {
            assert!(std::time::Instant::now() < dl, "timed out waiting for stream1 RequestSample");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        // Emit asynchronous fatal MEError(E_FAIL) on src1 while stream1 still has pending_requests=1.
        assert_eq!(
            com_call_slot_raw(
                src1,
                6, // IMFMediaEventGenerator::QueueEvent
                &[
                    ME_ERROR as u64,
                    (&Guid::ZERO as *const Guid) as u64,
                    E_FAIL as u32 as u64,
                    0,
                ],
            )
            .unwrap() as HRESULT,
            S_OK
        );

        // Session MUST immediately emit MEError(E_FAIL), halt the pump, stop BOTH sources & clock,
        // and transition out of Started without hanging or emitting MESessionEnded.
        let mut saw_err_hr: Option<HRESULT> = None;
        let dl_ev = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while saw_err_hr.is_none() && std::time::Instant::now() < dl_ev {
            let mut ev: *mut c_void = std::ptr::null_mut();
            if s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev) == S_OK && !ev.is_null() {
                let mut met = 0u32;
                let mut ev_hr: HRESULT = S_OK;
                let _ = com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0);
                let _ = com_call_slot(ev, 35, (&mut ev_hr as *mut HRESULT) as u64, 0, 0);
                com_call_release(ev);
                assert_ne!(met, ME_SESSION_ENDED, "fatal source MEError must not emit MESessionEnded");
                if met == ME_ERROR {
                    saw_err_hr = Some(ev_hr);
                }
            } else {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        assert_eq!(saw_err_hr, Some(E_FAIL));
        assert!(
            (*(src1 as *const TestMediaSource)).stops.load(Ordering::Acquire) >= 1,
            "failed source must be stopped"
        );
        assert!(
            (*(src2 as *const TestMediaSource)).stops.load(Ordering::Acquire) >= 1,
            "sibling source must also be stopped on fatal pipeline error"
        );
        assert_eq!(
            s_pause(sess),
            MF_E_INVALID_STATE_TRANSITION,
            "session must be Stopped after fatal pipeline error"
        );
        let mut clk: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_slot(sess, 14, (&mut clk as *mut *mut c_void) as u64, 0, 0), S_OK);
        let mut clk_state = 0u32;
        assert_eq!(com_call_slot(clk, 6, 0, (&mut clk_state as *mut u32) as u64, 0), S_OK);
        assert_eq!(clk_state, 2, "presentation clock must be STOPPED after fatal pipeline error");
        com_call_release(clk);

        // Even if src2 subsequently receives a sample, the halted pump must NOT deliver it.
        (*stream2).samples.lock().unwrap().push_back(
            make_sample_with_bytes(&[0xBB], 0, 0, 100_000) as usize,
        );
        (*stream2).hold_requests.store(false, Ordering::Release);
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(log1.0.lock().unwrap().samples.len(), 0);
        assert_eq!(log2.0.lock().unwrap().samples.len(), 0);

        assert_eq!(s_shutdown(sess), S_OK);
        com_call_release(sess);
        for p in [topo, src1, pd1, sd1, act1, cb1, src2, pd2, sd2, act2, cb2, mt] {
            com_call_release(p);
        }
    }
}

#[test]
fn media_session_stops_sources_and_clock_when_seek_restart_is_rejected() {
    unsafe {
        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);

        // 2-source topology: both start cleanly and hold requests open during active playback.
        let (src1, pd1, sd1) = make_test_media_source(mt, vec![]);
        let (src2, pd2, sd2) = make_test_media_source(mt, vec![]);
        let stream1 = (*(src1 as *const TestMediaSource)).stream as *const TestMediaStream;
        let stream2 = (*(src2 as *const TestMediaSource)).stream as *const TestMediaStream;
        (*stream1).hold_requests.store(true, Ordering::Release);
        (*stream2).hold_requests.store(true, Ordering::Release);

        let (cb1, log1) = make_grabber_callback();
        let (cb2, log2) = make_grabber_callback();
        let mut act1: *mut c_void = std::ptr::null_mut();
        let mut act2: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateSampleGrabberSinkActivate(mt, cb1, &mut act1), S_OK);
        assert_eq!(MFCreateSampleGrabberSinkActivate(mt, cb2, &mut act2), S_OK);

        let mut topo: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopology(&mut topo), S_OK);
        let add_pair = |src: *mut c_void, pd: *mut c_void, sd: *mut c_void, act: *mut c_void| {
            let mut snode: *mut c_void = std::ptr::null_mut();
            let mut onode: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &mut snode), S_OK);
            assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut onode), S_OK);
            assert_eq!(
                com_call_slot(snode, 27, (&MF_TOPONODE_SOURCE as *const Guid) as u64, src as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    snode,
                    27,
                    (&MF_TOPONODE_PRESENTATION_DESCRIPTOR as *const Guid) as u64,
                    pd as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    snode,
                    27,
                    (&MF_TOPONODE_STREAM_DESCRIPTOR as *const Guid) as u64,
                    sd as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(com_call_slot(onode, 33, act as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(snode, 40, 0, onode as u64, 0), S_OK);
            assert_eq!(com_call_slot(topo, 34, snode as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(topo, 34, onode as u64, 0, 0), S_OK);
            com_call_release(snode);
            com_call_release(onode);
        };
        add_pair(src1, pd1, sd1, act1);
        add_pair(src2, pd2, sd2, act2);

        let mut sess: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
        let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
            vslot(sess, 7);
        let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT =
            vslot(sess, 9);
        let s_pause: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 10);
        let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

        let pv_empty = [0u8; 24];
        assert_eq!(s_set_topo(sess, 0, topo), S_OK);
        assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);
        wait_for_session_event(sess, ME_SESSION_STARTED);

        let mut clk: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_slot(sess, 14, (&mut clk as *mut *mut c_void) as u64, 0, 0), S_OK);
        let mut clk_state = 0u32;
        assert_eq!(com_call_slot(clk, 6, 0, (&mut clk_state as *mut u32) as u64, 0), S_OK);
        assert_eq!(clk_state, 1, "clock should be RUNNING during active playback");

        // Now make src2 reject an explicit VT_I8 seek restart while src1 accepts it.
        (*(src2 as *const TestMediaSource))
            .start_hr
            .store(E_FAIL as u32, Ordering::Release);
        let mut pv_seek = [0u8; 24];
        std::ptr::write_unaligned(pv_seek.as_mut_ptr() as *mut u16, 20u16); // VT_I8
        std::ptr::write_unaligned(pv_seek.as_mut_ptr().add(8) as *mut i64, 1_000_000i64);

        assert_eq!(s_start(sess, std::ptr::null(), pv_seek.as_ptr()), E_FAIL);

        // Both sources and the presentation clock must be STOPPED, and session state must be
        // Stopped (not left claiming Started with no pump).
        assert_eq!(
            (*(src1 as *const TestMediaSource)).stops.load(Ordering::Acquire),
            1,
            "src1 must be stopped after src2 rejected seek restart"
        );
        assert_eq!(
            (*(src2 as *const TestMediaSource)).stops.load(Ordering::Acquire),
            1,
            "src2 must also be stopped when seek restart fails during active playback"
        );
        assert_eq!(com_call_slot(clk, 6, 0, (&mut clk_state as *mut u32) as u64, 0), S_OK);
        assert_eq!(clk_state, 2, "presentation clock must be STOPPED after rejected restart");
        assert_eq!(
            s_pause(sess),
            MF_E_INVALID_STATE_TRANSITION,
            "Pause must reject Stopped state after failed seek restart"
        );

        // Clearing the error and restarting with real samples must recover cleanly to MESessionEnded.
        (*(src2 as *const TestMediaSource))
            .start_hr
            .store(S_OK as u32, Ordering::Release);
        (*stream1).samples.lock().unwrap().push_back(
            make_sample_with_bytes(&[0xC1], 0, 0, 100_000) as usize,
        );
        (*stream2).samples.lock().unwrap().push_back(
            make_sample_with_bytes(&[0xC2], 0, 0, 100_000) as usize,
        );
        (*stream1).hold_requests.store(false, Ordering::Release);
        (*stream2).hold_requests.store(false, Ordering::Release);

        assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);
        wait_for_session_event(sess, ME_SESSION_ENDED);
        assert_eq!(log1.0.lock().unwrap().samples.len(), 1);
        assert_eq!(log1.0.lock().unwrap().samples[0].4, vec![0xC1]);
        assert_eq!(log2.0.lock().unwrap().samples.len(), 1);
        assert_eq!(log2.0.lock().unwrap().samples[0].4, vec![0xC2]);

        assert_eq!(s_shutdown(sess), S_OK);
        com_call_release(clk);
        com_call_release(sess);
        for p in [topo, src1, pd1, sd1, act1, cb1, src2, pd2, sd2, act2, cb2, mt] {
            com_call_release(p);
        }
    }
}

#[test]
fn media_session_clear_current_flag_handles_matching_mismatching_null_and_pending_queue() {
    unsafe {
        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);
        let pv_empty = [0u8; 24];

        // 1. Matching CLEAR_CURRENT(topo1) clears topo1, preserves pending [topo2, topo3],
        //    promotes and starts topo2 immediately, and plays through topo3 to MESessionEnded.
        //    Mismatching CLEAR_CURRENT(topo3) while topo1 is current is a no-op (does not queue topo3).
        {
            let (cb1, log1) = make_grabber_callback();
            let (cb2, log2) = make_grabber_callback();
            let (cb3, log3) = make_grabber_callback();
            let (topo1, src1, pd1, sd1, act1) = build_single_stream_topology(mt, cb1, vec![]);
            let (topo2, src2, pd2, sd2, act2) = build_single_stream_topology(
                mt,
                cb2,
                vec![make_sample_with_bytes(&[0xB2], 0, 0, 100_000)],
            );
            let (topo3, src3, pd3, sd3, act3) = build_single_stream_topology(
                mt,
                cb3,
                vec![make_sample_with_bytes(&[0xB3], 0, 0, 100_000)],
            );
            let stream1 = (*(src1 as *const TestMediaSource)).stream as *const TestMediaStream;
            (*stream1).hold_requests.store(true, Ordering::Release);

            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
            let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
                vslot(sess, 7);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT =
                vslot(sess, 9);
            let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

            // Unknown flag bits must be rejected with E_INVALIDARG.
            assert_eq!(s_set_topo(sess, 0x8, topo1), E_INVALIDARG);

            // Queue topo1 (current), topo2, and topo3; start playing topo1.
            assert_eq!(s_set_topo(sess, MFSESSION_SETTOPOLOGY_NORESOLUTION, topo1), S_OK);
            assert_eq!(s_set_topo(sess, 0, topo2), S_OK);
            assert_eq!(s_set_topo(sess, 0, topo3), S_OK);
            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);
            wait_for_session_event(sess, ME_SESSION_STARTED);

            // Mismatching CLEAR_CURRENT(topo2) must NOT clear topo1 and must NOT re-queue topo2.
            assert_eq!(s_set_topo(sess, MFSESSION_SETTOPOLOGY_CLEAR_CURRENT, topo2), S_OK);
            assert_eq!((*(src1 as *const TestMediaSource)).stops.load(Ordering::Acquire), 0);
            assert_eq!((*(src2 as *const TestMediaSource)).starts.load(Ordering::Acquire), 0);

            // Matching CLEAR_CURRENT(topo1) must clear topo1, NOT re-queue topo1, promote & start
            // topo2 immediately, and continue seamlessly to topo3 -> MESessionEnded.
            assert_eq!(s_set_topo(sess, MFSESSION_SETTOPOLOGY_CLEAR_CURRENT, topo1), S_OK);
            wait_for_session_event(sess, ME_SESSION_ENDED);

            assert_eq!((*(src1 as *const TestMediaSource)).starts.load(Ordering::Acquire), 1);
            assert_eq!((*(src1 as *const TestMediaSource)).stops.load(Ordering::Acquire), 1);
            assert_eq!(log1.0.lock().unwrap().samples.len(), 0);
            assert_eq!(log2.0.lock().unwrap().samples.len(), 1);
            assert_eq!(log2.0.lock().unwrap().samples[0].4, vec![0xB2]);
            assert_eq!(log3.0.lock().unwrap().samples.len(), 1);
            assert_eq!(log3.0.lock().unwrap().samples[0].4, vec![0xB3]);
            // Verify topo2 ran exactly once (not duplicated by the earlier mismatching CLEAR_CURRENT).
            assert_eq!((*(src2 as *const TestMediaSource)).starts.load(Ordering::Acquire), 1);

            assert_eq!(s_shutdown(sess), S_OK);
            com_call_release(sess);
            for p in [
                topo1, src1, pd1, sd1, act1, cb1,
                topo2, src2, pd2, sd2, act2, cb2,
                topo3, src3, pd3, sd3, act3, cb3,
            ] {
                com_call_release(p);
            }
        }

        // 2. Unconditional CLEAR_CURRENT(NULL) clears the active topology when no pending
        //    topologies exist, stops playback and presentation clock, and leaves no current topology.
        {
            let (cb1, _log1) = make_grabber_callback();
            let (topo1, src1, pd1, sd1, act1) = build_single_stream_topology(mt, cb1, vec![]);
            let stream1 = (*(src1 as *const TestMediaSource)).stream as *const TestMediaStream;
            (*stream1).hold_requests.store(true, Ordering::Release);

            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
            let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
                vslot(sess, 7);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT =
                vslot(sess, 9);
            let s_get_full: unsafe extern "win64" fn(*mut c_void, u32, u64, *mut *mut c_void) -> HRESULT =
                vslot(sess, 16);
            let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

            assert_eq!(s_set_topo(sess, 0, topo1), S_OK);
            assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);
            wait_for_session_event(sess, ME_SESSION_STARTED);

            assert_eq!(
                s_set_topo(sess, MFSESSION_SETTOPOLOGY_CLEAR_CURRENT, std::ptr::null_mut()),
                S_OK
            );
            assert_eq!((*(src1 as *const TestMediaSource)).stops.load(Ordering::Acquire), 1);

            let mut clk: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(sess, 14, (&mut clk as *mut *mut c_void) as u64, 0, 0), S_OK);
            let mut clk_state = 0u32;
            assert_eq!(com_call_slot(clk, 6, 0, (&mut clk_state as *mut u32) as u64, 0), S_OK);
            assert_eq!(clk_state, 2, "clock must be STOPPED after clearing the only topology");
            com_call_release(clk);

            let mut cur_topo: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                s_get_full(sess, MFSESSION_GETFULLTOPOLOGY_CURRENT, 0, &mut cur_topo),
                MF_E_INVALIDREQUEST
            );
            assert_eq!(
                s_start(sess, std::ptr::null(), pv_empty.as_ptr()),
                MF_E_INVALIDREQUEST
            );

            assert_eq!(s_shutdown(sess), S_OK);
            com_call_release(sess);
            for p in [topo1, src1, pd1, sd1, act1, cb1] {
                com_call_release(p);
            }
        }

        com_call_release(mt);
    }
}

#[test]
fn media_session_reentrant_stop_from_on_clock_start_suppresses_started_event() {
    use std::sync::atomic::AtomicUsize;

    #[repr(C)]
    struct StopOnStartCb {
        vtbl: *const usize,
        refs: AtomicU32,
        session: AtomicUsize,
        samples: AtomicU32,
    }

    unsafe extern "win64" fn scb_qi(
        this: usize,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        let g = read_guid(riid).unwrap();
        if g == IID_IUnknown
            || g == IID_IMFClockStateSink
            || g == IID_IMFSampleGrabberSinkCallback
        {
            (&*(this as *const StopOnStartCb))
                .refs
                .fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            return S_OK;
        }
        E_NOINTERFACE
    }
    unsafe extern "win64" fn scb_add_ref(this: usize) -> u32 {
        (&*(this as *const StopOnStartCb))
            .refs
            .fetch_add(1, Ordering::AcqRel)
            + 1
    }
    unsafe extern "win64" fn scb_release(this: usize) -> u32 {
        let obj = &*(this as *const StopOnStartCb);
        let prev = obj.refs.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut StopOnStartCb));
            0
        } else {
            prev.saturating_sub(1)
        }
    }
    unsafe extern "win64" fn scb_on_clock_start(this: usize, _sys: i64, _off: i64) -> HRESULT {
        let obj = &*(this as *const StopOnStartCb);
        let sess = obj.session.swap(0, Ordering::AcqRel);
        if sess != 0 {
            // Re-entrantly call IMFMediaSession::Stop (slot 11) from inside OnClockStart.
            let hr = com_call_slot(sess as *mut c_void, 11, 0, 0, 0);
            assert_eq!(hr, S_OK);
        }
        S_OK
    }
    unsafe extern "win64" fn scb_on_clock_stop(_this: usize, _sys: i64) -> HRESULT {
        S_OK
    }
    unsafe extern "win64" fn scb_on_clock_pause(_this: usize, _sys: i64) -> HRESULT {
        S_OK
    }
    unsafe extern "win64" fn scb_on_clock_restart(_this: usize, _sys: i64) -> HRESULT {
        S_OK
    }
    unsafe extern "win64" fn scb_on_clock_rate(_this: usize, _sys: i64, _rate: f32) -> HRESULT {
        S_OK
    }
    unsafe extern "win64" fn scb_on_set_clk(_this: usize, _clk: *mut c_void) -> HRESULT {
        S_OK
    }
    unsafe extern "win64" fn scb_on_sample(
        this: usize,
        _major: *const Guid,
        _flags: u32,
        _t: i64,
        _d: i64,
        _buf: *const u8,
        _len: u32,
    ) -> HRESULT {
        (&*(this as *const StopOnStartCb))
            .samples
            .fetch_add(1, Ordering::AcqRel);
        S_OK
    }
    unsafe extern "win64" fn scb_on_shutdown(_this: usize) -> HRESULT {
        S_OK
    }

    static SCB_VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    let vtbl = SCB_VTBL.get_or_init(|| {
        register_vtable([
            scb_qi as *const () as usize,
            scb_add_ref as *const () as usize,
            scb_release as *const () as usize,
            scb_on_clock_start as *const () as usize,
            scb_on_clock_stop as *const () as usize,
            scb_on_clock_pause as *const () as usize,
            scb_on_clock_restart as *const () as usize,
            scb_on_clock_rate as *const () as usize,
            scb_on_set_clk as *const () as usize,
            scb_on_sample as *const () as usize,
            scb_on_shutdown as *const () as usize,
        ])
    });

    unsafe {
        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &video_major), S_OK);

        let cb = Box::into_raw(Box::new(StopOnStartCb {
            vtbl: vtbl.as_ptr(),
            refs: AtomicU32::new(1),
            session: AtomicUsize::new(0),
            samples: AtomicU32::new(0),
        }));
        let (topo, src, pd, sd, act) = build_single_stream_topology(
            mt,
            cb as *mut c_void,
            vec![make_sample_with_bytes(&[0xD1], 0, 0, 100_000)],
        );

        let mut sess: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
        (*cb).session.store(sess as usize, Ordering::Release);

        let s_get_ev: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            vslot(sess, 3);
        let s_set_topo: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
            vslot(sess, 7);
        let s_start: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT =
            vslot(sess, 9);
        let s_pause: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 10);
        let s_shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sess, 13);

        let pv_empty = [0u8; 24];
        assert_eq!(s_set_topo(sess, 0, topo), S_OK);
        assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);

        // Drain all queued session events: we must see MESessionStopped and NEVER a stale
        // MESessionStarted or MF_TOPOSTATUS_STARTED_SOURCE emitted after Stop() canceled Start().
        let mut saw_stopped = false;
        loop {
            let mut ev: *mut c_void = std::ptr::null_mut();
            if s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev) != S_OK || ev.is_null() {
                break;
            }
            let mut met = 0u32;
            let _ = com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0);
            if met == ME_SESSION_TOPOLOGY_STATUS {
                let mut ts = 0u32;
                if com_call_slot(
                    ev,
                    7,
                    (&MF_EVENT_TOPOLOGY_STATUS as *const Guid) as u64,
                    (&mut ts as *mut u32) as u64,
                    0,
                ) == S_OK
                {
                    assert_ne!(
                        ts, MF_TOPOSTATUS_STARTED_SOURCE,
                        "canceled Start must not emit MF_TOPOSTATUS_STARTED_SOURCE"
                    );
                }
            }
            com_call_release(ev);
            assert_ne!(
                met, ME_SESSION_STARTED,
                "canceled Start must not emit MESessionStarted after re-entrant Stop()"
            );
            assert_ne!(met, ME_SESSION_ENDED);
            if met == ME_SESSION_STOPPED {
                saw_stopped = true;
            }
        }
        assert!(saw_stopped, "expected MESessionStopped from re-entrant Stop()");
        assert_eq!((*cb).samples.load(Ordering::Acquire), 0);
        assert_eq!((*(src as *const TestMediaSource)).stops.load(Ordering::Acquire), 1);
        assert_eq!(s_pause(sess), MF_E_INVALID_STATE_TRANSITION);

        let mut clk: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_slot(sess, 14, (&mut clk as *mut *mut c_void) as u64, 0, 0), S_OK);
        let mut clk_state = 0u32;
        assert_eq!(com_call_slot(clk, 6, 0, (&mut clk_state as *mut u32) as u64, 0), S_OK);
        assert_eq!(clk_state, 2, "clock must remain STOPPED after re-entrant Stop()");
        com_call_release(clk);

        assert_eq!(s_shutdown(sess), S_OK);
        com_call_release(sess);
        for p in [topo, src, pd, sd, act, cb as *mut c_void, mt] {
            com_call_release(p);
        }
    }
}

// ============================================================================
// Wine 11.23 Port Tests: IMFSourceReader/Ex, IMFTopoLoader, EVR Sink & GetService
// ============================================================================

/// Helper mock MFT that buffers `delay_frames` frames before emitting, records every
/// `ProcessMessage` received, and optionally signals `MF_E_TRANSFORM_STREAM_CHANGE` once.
#[repr(C)]
struct DelayMockMft {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<DelayMockMftState>,
}

struct DelayMockMftState {
    in_mt: usize,
    out_mt: usize,
    avail_out_mt: usize,
    reject_output: bool,
    delay_frames: usize,
    draining: bool,
    trigger_stream_change_once: bool,
    queue: VecDeque<usize>, // AddRef'd IMFSample*
    messages: Vec<u32>,
}

impl Drop for DelayMockMftState {
    fn drop(&mut self) {
        unsafe {
            for s in self.queue.drain(..) {
                if s != 0 {
                    com_call_release(s as *mut c_void);
                }
            }
            for p in [
                std::mem::replace(&mut self.in_mt, 0),
                std::mem::replace(&mut self.out_mt, 0),
                std::mem::replace(&mut self.avail_out_mt, 0),
            ] {
                if p != 0 {
                    com_call_release(p as *mut c_void);
                }
            }
        }
    }
}

unsafe fn create_delay_mock_mft(
    avail_out_mt: *mut c_void,
    delay_frames: usize,
    trigger_stream_change_once: bool,
) -> *mut DelayMockMft {
    use super::source_reader::{
        IID_IMFTransform, MftOutputDataBuffer, MftOutputStreamInfo,
        MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH,
        MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MF_E_TRANSFORM_NEED_MORE_INPUT,
        MF_E_TRANSFORM_STREAM_CHANGE, MF_E_TRANSFORM_TYPE_NOT_SET,
    };
    use crate::misc::mfplat::MF_E_NO_MORE_TYPES;

    unsafe extern "win64" fn mft_qi(
        this: usize,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        let g = read_guid(riid).unwrap();
        if g == IID_IUnknown || g == IID_IMFTransform {
            (&*(this as *const DelayMockMft))
                .refs
                .fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            return S_OK;
        }
        E_NOINTERFACE
    }
    unsafe extern "win64" fn mft_add_ref(this: usize) -> u32 {
        (&*(this as *const DelayMockMft))
            .refs
            .fetch_add(1, Ordering::AcqRel)
            + 1
    }
    unsafe extern "win64" fn mft_release(this: usize) -> u32 {
        let m = &*(this as *const DelayMockMft);
        let prev = m.refs.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut DelayMockMft));
            0
        } else {
            prev.saturating_sub(1)
        }
    }
    unsafe extern "win64" fn mft_limits(
        _this: usize,
        a: *mut u32,
        b: *mut u32,
        c: *mut u32,
        d: *mut u32,
    ) -> HRESULT {
        *a = 1;
        *b = 1;
        *c = 1;
        *d = 1;
        S_OK
    }
    unsafe extern "win64" fn mft_count(_this: usize, i: *mut u32, o: *mut u32) -> HRESULT {
        *i = 1;
        *o = 1;
        S_OK
    }
    unsafe extern "win64" fn mft_ids(
        _this: usize,
        _is: u32,
        i: *mut u32,
        _os: u32,
        o: *mut u32,
    ) -> HRESULT {
        *i = 0;
        *o = 0;
        S_OK
    }
    unsafe extern "win64" fn mft_in_info(_this: usize, _id: u32, p: *mut u8) -> HRESULT {
        std::ptr::write_bytes(p, 0, 24);
        S_OK
    }
    unsafe extern "win64" fn mft_out_info(
        _this: usize,
        _id: u32,
        info: *mut MftOutputStreamInfo,
    ) -> HRESULT {
        std::ptr::write_unaligned(
            info,
            MftOutputStreamInfo {
                dw_flags: MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
                cb_size: 0,
                cb_alignment: 0,
            },
        );
        S_OK
    }
    unsafe extern "win64" fn mft_no_attrs(_this: usize, pp: *mut *mut c_void) -> HRESULT {
        write_null_out(pp);
        crate::types::E_NOTIMPL
    }
    unsafe extern "win64" fn mft_no_sattrs(
        _this: usize,
        _id: u32,
        pp: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(pp);
        crate::types::E_NOTIMPL
    }
    unsafe extern "win64" fn mft_notimpl1(_this: usize, _a: u32) -> HRESULT {
        crate::types::E_NOTIMPL
    }
    unsafe extern "win64" fn mft_notimpl2(_this: usize, _a: u32, _b: *mut u32) -> HRESULT {
        crate::types::E_NOTIMPL
    }
    unsafe extern "win64" fn mft_in_avail(
        _this: usize,
        _id: u32,
        _idx: u32,
        pp: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(pp);
        MF_E_NO_MORE_TYPES
    }
    unsafe extern "win64" fn mft_out_avail(
        this: usize,
        _id: u32,
        idx: u32,
        pp: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(pp);
        if idx > 0 {
            return MF_E_NO_MORE_TYPES;
        }
        let m = &*(this as *const DelayMockMft);
        let st = m.state.lock().unwrap();
        let src = if st.avail_out_mt != 0 {
            st.avail_out_mt
        } else if st.out_mt != 0 {
            st.out_mt
        } else {
            st.in_mt
        };
        if src == 0 {
            return MF_E_NO_MORE_TYPES;
        }
        let mut cloned: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut cloned), S_OK);
        let _ = com_call_slot(src as *mut c_void, 32, cloned as usize as u64, 0, 0);
        *pp = cloned;
        S_OK
    }
    unsafe extern "win64" fn mft_set_in(
        this: usize,
        _id: u32,
        mt: *mut c_void,
        flags: u32,
    ) -> HRESULT {
        if (flags & 1) != 0 {
            return S_OK;
        }
        let m = &*(this as *const DelayMockMft);
        let old = {
            let mut st = m.state.lock().unwrap();
            if !mt.is_null() {
                com_call_add_ref(mt);
            }
            std::mem::replace(&mut st.in_mt, mt as usize)
        };
        if old != 0 {
            com_call_release(old as *mut c_void);
        }
        S_OK
    }
    unsafe extern "win64" fn mft_set_out(
        this: usize,
        _id: u32,
        mt: *mut c_void,
        flags: u32,
    ) -> HRESULT {
        if (flags & 1) != 0 {
            return S_OK;
        }
        let m = &*(this as *const DelayMockMft);
        let old = {
            let mut st = m.state.lock().unwrap();
            if st.reject_output {
                return crate::misc::mfplat::MF_E_INVALIDMEDIATYPE;
            }
            if !mt.is_null() {
                com_call_add_ref(mt);
            }
            std::mem::replace(&mut st.out_mt, mt as usize)
        };
        if old != 0 {
            com_call_release(old as *mut c_void);
        }
        S_OK
    }
    unsafe extern "win64" fn mft_get_in(
        this: usize,
        _id: u32,
        pp: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(pp);
        let m = &*(this as *const DelayMockMft);
        let st = m.state.lock().unwrap();
        if st.in_mt == 0 {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        com_call_add_ref(st.in_mt as *mut c_void);
        *pp = st.in_mt as *mut c_void;
        S_OK
    }
    unsafe extern "win64" fn mft_get_out(
        this: usize,
        _id: u32,
        pp: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(pp);
        let m = &*(this as *const DelayMockMft);
        let st = m.state.lock().unwrap();
        if st.out_mt == 0 {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        com_call_add_ref(st.out_mt as *mut c_void);
        *pp = st.out_mt as *mut c_void;
        S_OK
    }
    unsafe extern "win64" fn mft_status(_this: usize, _id: u32, f: *mut u32) -> HRESULT {
        *f = 1;
        S_OK
    }
    unsafe extern "win64" fn mft_out_status(_this: usize, f: *mut u32) -> HRESULT {
        *f = 1;
        S_OK
    }
    unsafe extern "win64" fn mft_bounds(_this: usize, _a: i64, _b: i64) -> HRESULT {
        crate::types::E_NOTIMPL
    }
    unsafe extern "win64" fn mft_proc_ev(_this: usize, _id: u32, _ev: *mut c_void) -> HRESULT {
        S_OK
    }
    unsafe extern "win64" fn mft_proc_msg(this: usize, msg: u32, _param: usize) -> HRESULT {
        let m = &*(this as *const DelayMockMft);
        let mut st = m.state.lock().unwrap();
        st.messages.push(msg);
        if msg == MFT_MESSAGE_COMMAND_DRAIN {
            st.draining = true;
        } else if msg == MFT_MESSAGE_COMMAND_FLUSH {
            st.draining = false;
            for s in st.queue.drain(..) {
                com_call_release(s as *mut c_void);
            }
        }
        S_OK
    }
    unsafe extern "win64" fn mft_proc_in(
        this: usize,
        _id: u32,
        sample: *mut c_void,
        _flags: u32,
    ) -> HRESULT {
        let m = &*(this as *const DelayMockMft);
        com_call_add_ref(sample);
        let mut st = m.state.lock().unwrap();
        st.draining = false;
        st.queue.push_back(sample as usize);
        S_OK
    }
    unsafe extern "win64" fn mft_proc_out(
        this: usize,
        _flags: u32,
        _count: u32,
        bufs: *mut MftOutputDataBuffer,
        status: *mut u32,
    ) -> HRESULT {
        *status = 0;
        let m = &*(this as *const DelayMockMft);
        let mut st = m.state.lock().unwrap();
        let ready = if st.draining {
            !st.queue.is_empty()
        } else {
            st.queue.len() > st.delay_frames
        };
        if !ready {
            return MF_E_TRANSFORM_NEED_MORE_INPUT;
        }
        if st.trigger_stream_change_once {
            st.trigger_stream_change_once = false;
            return MF_E_TRANSFORM_STREAM_CHANGE;
        }
        let sample = st.queue.pop_front().unwrap();
        let mut b = std::ptr::read_unaligned(bufs);
        b.p_sample = sample as *mut c_void;
        b.dw_status = 0;
        b.p_events = std::ptr::null_mut();
        std::ptr::write_unaligned(bufs, b);
        S_OK
    }

    static MFT_VTBL: OnceLock<[usize; 26]> = OnceLock::new();
    let vtbl = MFT_VTBL.get_or_init(|| {
        register_vtable([
            mft_qi as *const () as usize,
            mft_add_ref as *const () as usize,
            mft_release as *const () as usize,
            mft_limits as *const () as usize,
            mft_count as *const () as usize,
            mft_ids as *const () as usize,
            mft_in_info as *const () as usize,
            mft_out_info as *const () as usize,
            mft_no_attrs as *const () as usize,
            mft_no_sattrs as *const () as usize,
            mft_no_sattrs as *const () as usize,
            mft_notimpl1 as *const () as usize,
            mft_notimpl2 as *const () as usize,
            mft_in_avail as *const () as usize,
            mft_out_avail as *const () as usize,
            mft_set_in as *const () as usize,
            mft_set_out as *const () as usize,
            mft_get_in as *const () as usize,
            mft_get_out as *const () as usize,
            mft_status as *const () as usize,
            mft_out_status as *const () as usize,
            mft_bounds as *const () as usize,
            mft_proc_ev as *const () as usize,
            mft_proc_msg as *const () as usize,
            mft_proc_in as *const () as usize,
            mft_proc_out as *const () as usize,
        ])
    });

    if !avail_out_mt.is_null() {
        com_call_add_ref(avail_out_mt);
    }
    Box::into_raw(Box::new(DelayMockMft {
        vtbl: vtbl.as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(DelayMockMftState {
            in_mt: 0,
            out_mt: 0,
            avail_out_mt: avail_out_mt as usize,
            reject_output: false,
            delay_frames,
            draining: false,
            trigger_stream_change_once,
            queue: VecDeque::new(),
            messages: Vec::new(),
        }),
    }))
}

/// Multi-stream mock `IMFMediaSource` + `IMFMediaStream` supporting `Start`, seek (`MFMEDIASOURCE_CAN_SEEK`),
/// `MEStreamTick`, `MEStreamFormatChanged`, `MEBufferingStarted`, and re-seeding post-seek samples.
enum MockStreamEvent {
    Sample(usize),      // AddRef'd IMFSample*
    Tick(i64),          // MEStreamTick with VT_I8 timestamp
    FormatChange(usize), // AddRef'd IMFMediaType*
}

struct MockReaderStreamState {
    sd: usize,
    eq: usize,
    source: usize,
    events: VecDeque<MockStreamEvent>,
    post_seek_events: VecDeque<MockStreamEvent>,
}

impl Drop for MockReaderStreamState {
    fn drop(&mut self) {
        unsafe {
            for ev in self.events.drain(..).chain(self.post_seek_events.drain(..)) {
                match ev {
                    MockStreamEvent::Sample(p) | MockStreamEvent::FormatChange(p) if p != 0 => {
                        com_call_release(p as *mut c_void);
                    }
                    _ => {}
                }
            }
            if self.eq != 0 {
                let _ = com_call_slot(self.eq as *mut c_void, 9, 0, 0, 0);
                com_call_release(self.eq as *mut c_void);
            }
            if self.sd != 0 {
                com_call_release(self.sd as *mut c_void);
            }
        }
    }
}

#[repr(C)]
struct MockReaderStream {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<MockReaderStreamState>,
}

struct MockReaderSourceState {
    pd: usize,
    eq: usize,
    started_once: bool,
    caps: u32,
    streams: Vec<usize>, // AddRef'd MockReaderStream*
}

impl Drop for MockReaderSourceState {
    fn drop(&mut self) {
        unsafe {
            for s in self.streams.drain(..) {
                if s != 0 {
                    com_call_release(s as *mut c_void);
                }
            }
            if self.eq != 0 {
                let _ = com_call_slot(self.eq as *mut c_void, 9, 0, 0, 0);
                com_call_release(self.eq as *mut c_void);
            }
            if self.pd != 0 {
                com_call_release(self.pd as *mut c_void);
            }
        }
    }
}

#[repr(C)]
struct MockReaderSource {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<MockReaderSourceState>,
    shutdown_calls: AtomicU32,
    stop_calls: AtomicU32,
}

unsafe fn queue_eq_var(eq: usize, met: u32, pv: *const u8) {
    let g = Guid::ZERO;
    // IMFMediaEventQueue::QueueEventParamVar = slot 7
    let _ = com_call_slot_raw(
        eq as *mut c_void,
        7,
        &[met as u64, (&g as *const Guid) as u64, S_OK as u32 as u64, pv as u64],
    );
}

unsafe fn queue_eq_unk(eq: usize, met: u32, unk: *mut c_void) {
    let g = Guid::ZERO;
    // IMFMediaEventQueue::QueueEventParamUnk = slot 8
    let _ = com_call_slot_raw(
        eq as *mut c_void,
        8,
        &[met as u64, (&g as *const Guid) as u64, S_OK as u32 as u64, unk as usize as u64],
    );
}

unsafe fn create_mock_reader_source(
    stream_defs: Vec<(u32, *mut c_void, Vec<MockStreamEvent>, Vec<MockStreamEvent>)>,
    caps: u32,
) -> *mut MockReaderSource {
    create_mock_reader_source_with_current(stream_defs, caps, true)
}

unsafe fn create_mock_reader_source_with_current(
    stream_defs: Vec<(u32, *mut c_void, Vec<MockStreamEvent>, Vec<MockStreamEvent>)>,
    caps: u32,
    set_current: bool,
) -> *mut MockReaderSource {
    use super::source_reader::{
        ME_SOURCE_SEEKED, ME_SOURCE_STARTED, ME_STREAM_FORMAT_CHANGED, ME_STREAM_SEEKED,
        ME_STREAM_STARTED, ME_STREAM_TICK,
    };

    unsafe extern "win64" fn ms_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        write_null_out(ppv);
        let g = read_guid(riid).unwrap();
        if g == IID_IUnknown || g == IID_IMFMediaEventGenerator || g == IID_IMFMediaStream {
            (&*(this as *const MockReaderStream)).refs.fetch_add(1, Ordering::AcqRel);
            *ppv = this as *mut c_void;
            return S_OK;
        }
        E_NOINTERFACE
    }
    unsafe extern "win64" fn ms_add(this: usize) -> u32 {
        (&*(this as *const MockReaderStream)).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
    unsafe extern "win64" fn ms_rel(this: usize) -> u32 {
        let s = &*(this as *const MockReaderStream);
        let p = s.refs.fetch_sub(1, Ordering::Release);
        if p == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut MockReaderStream));
            0
        } else {
            p.saturating_sub(1)
        }
    }
    unsafe extern "win64" fn ms_get_ev(this: usize, f: u32, pp: *mut *mut c_void) -> HRESULT {
        let eq = (&*(this as *const MockReaderStream)).state.lock().unwrap().eq;
        com_call_slot(eq as *mut c_void, 3, f as u64, pp as u64, 0)
    }
    unsafe extern "win64" fn ms_begin(this: usize, cb: *mut c_void, st: *mut c_void) -> HRESULT {
        let eq = (&*(this as *const MockReaderStream)).state.lock().unwrap().eq;
        com_call_slot(eq as *mut c_void, 4, cb as u64, st as u64, 0)
    }
    unsafe extern "win64" fn ms_end(this: usize, ar: *mut c_void, pp: *mut *mut c_void) -> HRESULT {
        let eq = (&*(this as *const MockReaderStream)).state.lock().unwrap().eq;
        com_call_slot(eq as *mut c_void, 5, ar as u64, pp as u64, 0)
    }
    unsafe extern "win64" fn ms_queue(this: usize, met: u32, ext: *const Guid, hr: HRESULT, pv: *const u8) -> HRESULT {
        let eq = (&*(this as *const MockReaderStream)).state.lock().unwrap().eq;
        com_call_slot_raw(eq as *mut c_void, 7, &[met as u64, ext as u64, hr as u32 as u64, pv as u64]).unwrap() as u32 as HRESULT
    }
    unsafe extern "win64" fn ms_get_src(this: usize, pp: *mut *mut c_void) -> HRESULT {
        let src = (&*(this as *const MockReaderStream)).state.lock().unwrap().source;
        com_call_add_ref(src as *mut c_void);
        *pp = src as *mut c_void;
        S_OK
    }
    unsafe extern "win64" fn ms_get_sd(this: usize, pp: *mut *mut c_void) -> HRESULT {
        let sd = (&*(this as *const MockReaderStream)).state.lock().unwrap().sd;
        com_call_add_ref(sd as *mut c_void);
        *pp = sd as *mut c_void;
        S_OK
    }
    unsafe extern "win64" fn ms_req_sample(this: usize, _tok: *mut c_void) -> HRESULT {
        let (eq, next) = {
            let mut st = (&*(this as *const MockReaderStream)).state.lock().unwrap();
            (st.eq, st.events.pop_front())
        };
        match next {
            Some(MockStreamEvent::Sample(sample)) => {
                queue_eq_unk(eq, ME_MEDIA_SAMPLE, sample as *mut c_void);
                com_call_release(sample as *mut c_void);
            }
            Some(MockStreamEvent::Tick(ts)) => {
                let mut pv = [0u8; 24];
                pv[0..2].copy_from_slice(&20u16.to_le_bytes()); // VT_I8
                pv[8..16].copy_from_slice(&ts.to_le_bytes());
                queue_eq_var(eq, ME_STREAM_TICK, pv.as_ptr());
            }
            Some(MockStreamEvent::FormatChange(mt)) => {
                queue_eq_unk(eq, ME_STREAM_FORMAT_CHANGED, mt as *mut c_void);
                com_call_release(mt as *mut c_void);
                // Immediately deliver next sample or EOS right after format change event!
                return ms_req_sample(this, std::ptr::null_mut());
            }
            None => {
                queue_eq_var(eq, ME_END_OF_STREAM, std::ptr::null());
            }
        }
        S_OK
    }
    static MS_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    let ms_vtbl = MS_VTBL.get_or_init(|| {
        register_vtable([
            ms_qi as *const () as usize,
            ms_add as *const () as usize,
            ms_rel as *const () as usize,
            ms_get_ev as *const () as usize,
            ms_begin as *const () as usize,
            ms_end as *const () as usize,
            ms_queue as *const () as usize,
            ms_get_src as *const () as usize,
            ms_get_sd as *const () as usize,
            ms_req_sample as *const () as usize,
        ])
    });

    unsafe extern "win64" fn src_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        write_null_out(ppv);
        let g = read_guid(riid).unwrap();
        if g == IID_IUnknown || g == IID_IMFMediaEventGenerator || g == IID_IMFMediaSource {
            (&*(this as *const MockReaderSource)).refs.fetch_add(1, Ordering::AcqRel);
            *ppv = this as *mut c_void;
            return S_OK;
        }
        E_NOINTERFACE
    }
    unsafe extern "win64" fn src_add(this: usize) -> u32 {
        (&*(this as *const MockReaderSource)).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
    unsafe extern "win64" fn src_rel(this: usize) -> u32 {
        let s = &*(this as *const MockReaderSource);
        let p = s.refs.fetch_sub(1, Ordering::Release);
        if p == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut MockReaderSource));
            0
        } else {
            p.saturating_sub(1)
        }
    }
    unsafe extern "win64" fn src_get_ev(this: usize, f: u32, pp: *mut *mut c_void) -> HRESULT {
        let eq = (&*(this as *const MockReaderSource)).state.lock().unwrap().eq;
        com_call_slot(eq as *mut c_void, 3, f as u64, pp as u64, 0)
    }
    unsafe extern "win64" fn src_begin(this: usize, cb: *mut c_void, st: *mut c_void) -> HRESULT {
        let eq = (&*(this as *const MockReaderSource)).state.lock().unwrap().eq;
        com_call_slot(eq as *mut c_void, 4, cb as u64, st as u64, 0)
    }
    unsafe extern "win64" fn src_end(this: usize, ar: *mut c_void, pp: *mut *mut c_void) -> HRESULT {
        let eq = (&*(this as *const MockReaderSource)).state.lock().unwrap().eq;
        com_call_slot(eq as *mut c_void, 5, ar as u64, pp as u64, 0)
    }
    unsafe extern "win64" fn src_queue(this: usize, met: u32, ext: *const Guid, hr: HRESULT, pv: *const u8) -> HRESULT {
        let eq = (&*(this as *const MockReaderSource)).state.lock().unwrap().eq;
        com_call_slot_raw(eq as *mut c_void, 7, &[met as u64, ext as u64, hr as u32 as u64, pv as u64]).unwrap() as u32 as HRESULT
    }
    unsafe extern "win64" fn src_caps(this: usize, out: *mut u32) -> HRESULT {
        *out = (&*(this as *const MockReaderSource)).state.lock().unwrap().caps;
        S_OK
    }
    unsafe extern "win64" fn src_create_pd(this: usize, pp: *mut *mut c_void) -> HRESULT {
        let pd = (&*(this as *const MockReaderSource)).state.lock().unwrap().pd;
        // Clone PD so reader owns an independent copy
        com_call_slot(pd as *mut c_void, 37, pp as u64, 0, 0)
    }
    unsafe extern "win64" fn src_start(
        this: usize,
        _pd: *mut c_void,
        _fmt: *const Guid,
        pos: *const u8,
    ) -> HRESULT {
        let (eq, streams, is_seek) = {
            let mut st = (&*(this as *const MockReaderSource)).state.lock().unwrap();
            let vt = if pos.is_null() { 0 } else { u16::from_le_bytes([*pos, *pos.add(1)]) };
            let is_seek = st.started_once && vt != 0;
            st.started_once = true;
            (st.eq, st.streams.clone(), is_seek)
        };

        if !is_seek {
            for &s in &streams {
                queue_eq_unk(eq, ME_NEW_STREAM, s as *mut c_void);
            }
            queue_eq_var(eq, ME_SOURCE_STARTED, std::ptr::null());
            for &s in &streams {
                let seq = (&*(s as *const MockReaderStream)).state.lock().unwrap().eq;
                queue_eq_var(seq, ME_STREAM_STARTED, std::ptr::null());
            }
        } else {
            // Re-seed stream events with post-seek events!
            for &s in &streams {
                let seq = {
                    let mut sst = (&*(s as *const MockReaderStream)).state.lock().unwrap();
                    let next_evs = std::mem::take(&mut sst.post_seek_events);
                    sst.events = next_evs;
                    sst.eq
                };
                queue_eq_var(seq, ME_STREAM_SEEKED, std::ptr::null());
            }
            queue_eq_var(eq, ME_SOURCE_SEEKED, std::ptr::null());
        }
        S_OK
    }
    unsafe extern "win64" fn src_stop(this: usize) -> HRESULT {
        (&*(this as *const MockReaderSource)).stop_calls.fetch_add(1, Ordering::SeqCst);
        let (eq, streams) = {
            let st = (&*(this as *const MockReaderSource)).state.lock().unwrap();
            (st.eq, st.streams.clone())
        };
        queue_eq_var(eq, ME_SOURCE_STOPPED, std::ptr::null());
        for s in streams {
            let seq = (&*(s as *const MockReaderStream)).state.lock().unwrap().eq;
            queue_eq_var(seq, ME_STREAM_STOPPED, std::ptr::null());
        }
        S_OK
    }
    unsafe extern "win64" fn src_pause(_this: usize) -> HRESULT {
        S_OK
    }
    unsafe extern "win64" fn src_shutdown(this: usize) -> HRESULT {
        let source = &*(this as *const MockReaderSource);
        source.shutdown_calls.fetch_add(1, Ordering::SeqCst);
        let (eq, streams) = {
            let state = source.state.lock().unwrap();
            (state.eq, state.streams.clone())
        };
        // Complete outstanding BeginGetEvent requests, including the source
        // and callback references that the test event queues are holding.
        for stream in streams {
            let queue = (&*(stream as *const MockReaderStream)).state.lock().unwrap().eq;
            let _ = com_call_slot(queue as *mut c_void, 9, 0, 0, 0);
        }
        com_call_slot(eq as *mut c_void, 9, 0, 0, 0)
    }
    static SRC_VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    let src_vtbl = SRC_VTBL.get_or_init(|| {
        register_vtable([
            src_qi as *const () as usize,
            src_add as *const () as usize,
            src_rel as *const () as usize,
            src_get_ev as *const () as usize,
            src_begin as *const () as usize,
            src_end as *const () as usize,
            src_queue as *const () as usize,
            src_caps as *const () as usize,
            src_create_pd as *const () as usize,
            src_start as *const () as usize,
            src_stop as *const () as usize,
            src_pause as *const () as usize,
            src_shutdown as *const () as usize,
        ])
    });

    let mut sds = Vec::new();
    let mut stream_objs = Vec::new();
    for (id, mt, evs, seek_evs) in stream_defs {
        let mut sd: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateStreamDescriptor(id, 1, &mt, &mut sd), S_OK);
        if set_current {
            let mut handler: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(sd, 34, (&mut handler as *mut *mut c_void) as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(handler, 6, mt as usize as u64, 0, 0), S_OK);
            com_call_release(handler);
        }

        let mut seq: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateEventQueue(&mut seq), S_OK);
        com_call_add_ref(sd);
        let stream = Box::into_raw(Box::new(MockReaderStream {
            vtbl: ms_vtbl.as_ptr(),
            refs: AtomicU32::new(1),
            state: Mutex::new(MockReaderStreamState {
                sd: sd as usize,
                eq: seq as usize,
                source: 0,
                events: evs.into(),
                post_seek_events: seek_evs.into(),
            }),
        }));
        sds.push(sd);
        stream_objs.push(stream as usize);
    }

    let mut pd: *mut c_void = std::ptr::null_mut();
    assert_eq!(
        MFCreatePresentationDescriptor(sds.len() as u32, sds.as_mut_ptr(), &mut pd),
        S_OK
    );
    for (i, sd) in sds.into_iter().enumerate() {
        assert_eq!(com_call_slot(pd, 35, i as u64, 0, 0), S_OK); // SelectStream
        com_call_release(sd);
    }

    let mut src_eq: *mut c_void = std::ptr::null_mut();
    assert_eq!(MFCreateEventQueue(&mut src_eq), S_OK);
    let src = Box::into_raw(Box::new(MockReaderSource {
        vtbl: src_vtbl.as_ptr(),
        refs: AtomicU32::new(1),
        shutdown_calls: AtomicU32::new(0),
        stop_calls: AtomicU32::new(0),
        state: Mutex::new(MockReaderSourceState {
            pd: pd as usize,
            eq: src_eq as usize,
            started_once: false,
            caps,
            streams: stream_objs.clone(),
        }),
    }));
    for s in stream_objs {
        (&*(s as *const MockReaderStream)).state.lock().unwrap().source = src as usize;
    }
    src
}

#[test]
fn source_reader_stream_selection_eos_mft_drain_flush_seek_and_events() {
    use super::source_reader::*;
    use crate::misc::mfplat::format_helpers::{
        MF_AUDIO_FORMAT_PCM, MF_MEDIA_TYPE_AUDIO, MF_MEDIA_TYPE_VIDEO, MF_VIDEO_FORMAT_NV12,
        MF_VIDEO_FORMAT_RGB32,
    };
    use crate::types::{BOOL, FALSE, TRUE};

    unsafe {
        // Build video + audio media types
        let make_mt = |major: &Guid, sub: &Guid| -> *mut c_void {
            let mut mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut mt), S_OK);
            assert_eq!(com_call_slot(mt, 24, (&MF_MT_MAJOR_TYPE as *const Guid) as u64, (major as *const Guid) as u64, 0), S_OK);
            assert_eq!(com_call_slot(mt, 24, (&MF_MT_SUBTYPE as *const Guid) as u64, (sub as *const Guid) as u64, 0), S_OK);
            mt
        };
        let vid_mt = make_mt(&MF_MEDIA_TYPE_VIDEO, &MF_VIDEO_FORMAT_NV12);
        let vid_rgb_mt = make_mt(&MF_MEDIA_TYPE_VIDEO, &MF_VIDEO_FORMAT_RGB32);
        let aud_mt = make_mt(&MF_MEDIA_TYPE_AUDIO, &MF_AUDIO_FORMAT_PCM);

        // Video stream: 3 frames + format change + 2 post-seek frames
        // Audio stream: tick at 25 + 2 samples
        let vid_events = vec![
            MockStreamEvent::Sample(make_sample_with_bytes(&[1], 0, 100, 10) as usize),
            MockStreamEvent::Sample(make_sample_with_bytes(&[2], 0, 200, 10) as usize),
            MockStreamEvent::Sample(make_sample_with_bytes(&[3], 0, 300, 10) as usize),
        ];
        let vid_seek_events = vec![
            MockStreamEvent::FormatChange({
                com_call_add_ref(vid_mt);
                vid_mt as usize
            }),
            MockStreamEvent::Sample(make_sample_with_bytes(&[9], 0, 500, 10) as usize),
        ];
        let aud_events = vec![
            MockStreamEvent::Tick(25),
            MockStreamEvent::Sample(make_sample_with_bytes(&[0xA1], 0, 50, 10) as usize),
            MockStreamEvent::Sample(make_sample_with_bytes(&[0xA2], 0, 250, 10) as usize),
        ];

        let src = create_mock_reader_source(
            vec![
                (10, vid_mt, vid_events, vid_seek_events),
                (20, aud_mt, aud_events, vec![]),
            ],
            MFMEDIASOURCE_CAN_SEEK,
        );

        let mut reader: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            crate::misc::mfreadwrite::MFCreateSourceReaderFromMediaSource(
                src as *mut c_void,
                std::ptr::null_mut(),
                &mut reader,
            ),
            S_OK
        );
        let mut reader_ex: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(reader, &IID_IMFSourceReaderEx, &mut reader_ex), S_OK);

        let get_sel: unsafe extern "win64" fn(*mut c_void, u32, *mut BOOL) -> HRESULT = vslot(reader_ex, 3);
        let set_sel: unsafe extern "win64" fn(*mut c_void, u32, BOOL) -> HRESULT = vslot(reader_ex, 4);
        let get_native: unsafe extern "win64" fn(*mut c_void, u32, u32, *mut *mut c_void) -> HRESULT = vslot(reader_ex, 5);
        let get_cur: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(reader_ex, 6);
        let set_pos: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT = vslot(reader_ex, 8);
        let read_sample: unsafe extern "win64" fn(*mut c_void, u32, u32, *mut u32, *mut u32, *mut i64, *mut *mut c_void) -> HRESULT =
            vslot(reader_ex, 9);
        let flush: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(reader_ex, 10);
        let get_pres_attr: unsafe extern "win64" fn(*mut c_void, u32, *const Guid, *mut u8) -> HRESULT = vslot(reader_ex, 12);
        let add_xform: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT = vslot(reader_ex, 14);
        let remove_xforms: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(reader_ex, 15);
        let get_xform: unsafe extern "win64" fn(*mut c_void, u32, u32, *mut Guid, *mut *mut c_void) -> HRESULT =
            vslot(reader_ex, 16);

        // 1. Stream selection & invalid index checks
        let mut sel = FALSE;
        assert_eq!(get_sel(reader_ex, MF_SOURCE_READER_FIRST_VIDEO_STREAM, &mut sel), S_OK);
        assert_eq!(sel, TRUE);
        assert_eq!(get_sel(reader_ex, MF_SOURCE_READER_FIRST_AUDIO_STREAM, &mut sel), S_OK);
        assert_eq!(sel, TRUE);
        assert_eq!(get_sel(reader_ex, 99, &mut sel), MF_E_INVALIDSTREAMNUMBER);

        // Deselect all -> ANY_STREAM returns MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED,
        // and specific deselected stream returns MF_E_INVALIDREQUEST!
        assert_eq!(set_sel(reader_ex, MF_SOURCE_READER_ALL_STREAMS, FALSE), S_OK);
        let (mut actual, mut sflags, mut ts) = (0u32, 0u32, 0i64);
        let mut samp: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            read_sample(reader_ex, MF_SOURCE_READER_ANY_STREAM, 0, &mut actual, &mut sflags, &mut ts, &mut samp),
            MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED
        );
        assert_eq!(
            read_sample(reader_ex, MF_SOURCE_READER_FIRST_VIDEO_STREAM, 0, &mut actual, &mut sflags, &mut ts, &mut samp),
            MF_E_INVALIDREQUEST
        );
        assert_eq!(set_sel(reader_ex, MF_SOURCE_READER_ALL_STREAMS, TRUE), S_OK);

        // Verify GetPresentationAttribute(MEDIASOURCE, CHARACTERISTICS) returns VT_UI4 == CAN_SEEK
        let mut pv_caps = [0u8; 24];
        assert_eq!(
            get_pres_attr(
                reader_ex,
                MF_SOURCE_READER_MEDIASOURCE,
                &MF_SOURCE_READER_MEDIASOURCE_CHARACTERISTICS,
                pv_caps.as_mut_ptr(),
            ),
            S_OK
        );
        assert_eq!(u16::from_le_bytes([pv_caps[0], pv_caps[1]]), 19); // VT_UI4
        assert_eq!(u32::from_le_bytes(pv_caps[8..12].try_into().unwrap()), MFMEDIASOURCE_CAN_SEEK);

        // Verify GetNativeMediaType(CURRENT_TYPE_INDEX)
        let mut nat_mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            get_native(reader_ex, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_CURRENT_TYPE_INDEX, &mut nat_mt),
            S_OK
        );
        com_call_release(nat_mt);

        // 2. Attach 2-frame buffering MFT (with stream-change trigger) on video stream!
        let mft = create_delay_mock_mft(vid_rgb_mt, 2, true);
        assert_eq!(add_xform(reader_ex, MF_SOURCE_READER_FIRST_VIDEO_STREAM, mft as *mut c_void), S_OK);

        let mut got_mft: *mut c_void = std::ptr::null_mut();
        let mut got_cat = Guid::ZERO;
        assert_eq!(
            get_xform(reader_ex, MF_SOURCE_READER_FIRST_VIDEO_STREAM, 0, &mut got_cat, &mut got_mft),
            S_OK
        );
        assert_eq!(got_mft, mft as *mut c_void);
        com_call_release(got_mft);

        // Read all 3 video frames: frame 0 arrives after 3 inputs (with CURRENTMEDIATYPECHANGED!),
        // then source hits EOS, MFT receives NOTIFY_END_OF_STREAM + COMMAND_DRAIN, and buffered
        // tail frames 1 & 2 MUST be delivered before ENDOFSTREAM!
        let mut got_vid_ts = Vec::new();
        let mut saw_mt_changed = false;
        loop {
            let mut s: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                read_sample(
                    reader_ex,
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                    0,
                    &mut actual,
                    &mut sflags,
                    &mut ts,
                    &mut s,
                ),
                S_OK
            );
            assert_eq!(actual, 0);
            if (sflags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED) != 0 {
                saw_mt_changed = true;
            }
            if (sflags & MF_SOURCE_READERF_ENDOFSTREAM) != 0 {
                assert!(s.is_null());
                break;
            }
            assert!(!s.is_null());
            got_vid_ts.push(ts);
            com_call_release(s);
        }
        assert_eq!(
            got_vid_ts,
            vec![100, 200, 300],
            "all 3 frames (including 2 buffered MFT tail frames) must drain before EOS"
        );
        assert!(saw_mt_changed, "MF_E_TRANSFORM_STREAM_CHANGE must flag CURRENTMEDIATYPECHANGED");
        {
            let msgs = &(*mft).state.lock().unwrap().messages;
            let eos_pos = msgs.iter().position(|&m| m == MFT_MESSAGE_NOTIFY_END_OF_STREAM);
            let drain_pos = msgs.iter().position(|&m| m == MFT_MESSAGE_COMMAND_DRAIN);
            assert!(
                matches!((eos_pos, drain_pos), (Some(e), Some(d)) if e < d),
                "expected NOTIFY_END_OF_STREAM before COMMAND_DRAIN, got {:?}",
                msgs
            );
        }

        // Verify current media type reflects MFT output type (RGB32)
        let mut cur_mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_cur(reader_ex, MF_SOURCE_READER_FIRST_VIDEO_STREAM, &mut cur_mt), S_OK);
        let mut cur_sub = Guid::ZERO;
        assert_eq!(com_call_slot(cur_mt, 10, (&MF_MT_SUBTYPE as *const Guid) as u64, (&mut cur_sub as *mut Guid) as u64, 0), S_OK);
        assert_eq!(cur_sub, MF_VIDEO_FORMAT_RGB32);
        com_call_release(cur_mt);

        // 3. Read audio stream via ANY_STREAM (video is already EOS-drained, so audio wins!):
        //    First MEStreamTick(25), then samples 50 & 250, then EOS.
        assert_eq!(
            read_sample(reader_ex, MF_SOURCE_READER_ANY_STREAM, 0, &mut actual, &mut sflags, &mut ts, &mut samp),
            S_OK
        );
        assert_eq!(actual, 1);
        assert_eq!(sflags, MF_SOURCE_READERF_STREAMTICK);
        assert_eq!(ts, 25);
        assert!(samp.is_null());

        let mut aud_ts = Vec::new();
        loop {
            let mut s: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                read_sample(reader_ex, MF_SOURCE_READER_FIRST_AUDIO_STREAM, 0, &mut actual, &mut sflags, &mut ts, &mut s),
                S_OK
            );
            if (sflags & MF_SOURCE_READERF_ENDOFSTREAM) != 0 {
                break;
            }
            aud_ts.push(ts);
            com_call_release(s);
        }
        assert_eq!(aud_ts, vec![50, 250]);

        // 4. Flush + RemoveAllTransformsForStream + SetCurrentPosition -> clears EOS, flushes MFT,
        //    delivers post-seek sample with NATIVEMEDIATYPECHANGED!
        assert_eq!(flush(reader_ex, 99), MF_E_INVALIDSTREAMNUMBER);
        assert_eq!(flush(reader_ex, MF_SOURCE_READER_FIRST_VIDEO_STREAM), S_OK);
        assert!(
            (*mft).state.lock().unwrap().messages.contains(&MFT_MESSAGE_COMMAND_FLUSH),
            "Flush must send MFT_MESSAGE_COMMAND_FLUSH"
        );
        assert_eq!(remove_xforms(reader_ex, MF_SOURCE_READER_FIRST_VIDEO_STREAM), S_OK);

        let mut pv_seek = [0u8; 24];
        pv_seek[0..2].copy_from_slice(&20u16.to_le_bytes()); // VT_I8
        pv_seek[8..16].copy_from_slice(&500i64.to_le_bytes());
        assert_eq!(set_pos(reader_ex, &Guid::ZERO, pv_seek.as_ptr()), S_OK);

        let mut post_samp: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            read_sample(
                reader_ex,
                MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                0,
                &mut actual,
                &mut sflags,
                &mut ts,
                &mut post_samp,
            ),
            S_OK
        );
        assert_eq!(ts, 500);
        assert_ne!(
            sflags & MF_SOURCE_READERF_NATIVEMEDIATYPECHANGED,
            0,
            "MEStreamFormatChanged must flag NATIVEMEDIATYPECHANGED"
        );
        assert!(!post_samp.is_null());
        com_call_release(post_samp);

        com_call_release(mft as *mut c_void);
        com_call_release(reader_ex);
        com_call_release(reader);
        assert_eq!((*src).shutdown_calls.load(Ordering::SeqCst), 1);
        com_call_release(src as *mut c_void);
        com_call_release(vid_mt);
        com_call_release(vid_rgb_mt);
        com_call_release(aud_mt);
    }
}

#[test]
fn source_reader_async_callback_eos_drain_flush_and_events() {
    use super::source_reader::*;
    use crate::misc::mfplat::format_helpers::{
        MF_MEDIA_TYPE_VIDEO, MF_VIDEO_FORMAT_NV12, MF_VIDEO_FORMAT_RGB32,
    };
    use crate::misc::mfplat::{MFShutdown, MFStartup, MF_VERSION};

    unsafe {
        assert_eq!(MFStartup(MF_VERSION, 0), S_OK);

        #[derive(Default)]
        struct AsyncLog {
            samples: Vec<(HRESULT, u32, u32, i64, bool)>,
            flushes: Vec<u32>,
            events: Vec<(u32, u32)>,
        }

        #[repr(C)]
        struct TestReaderCb {
            vtbl: *const usize,
            refs: AtomicU32,
            log: Arc<(Mutex<AsyncLog>, Condvar)>,
        }
        unsafe extern "win64" fn rcb_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            write_null_out(ppv);
            let g = read_guid(riid).unwrap();
            if g == IID_IUnknown || g == IID_IMFSourceReaderCallback {
                (&*(this as *const TestReaderCb)).refs.fetch_add(1, Ordering::AcqRel);
                *ppv = this as *mut c_void;
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe extern "win64" fn rcb_add(this: usize) -> u32 {
            (&*(this as *const TestReaderCb)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn rcb_rel(this: usize) -> u32 {
            let c = &*(this as *const TestReaderCb);
            let p = c.refs.fetch_sub(1, Ordering::Release);
            if p == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(this as *mut TestReaderCb));
                0
            } else {
                p.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn rcb_on_read(
            this: usize,
            hr: HRESULT,
            idx: u32,
            flags: u32,
            ts: i64,
            sample: *mut c_void,
        ) -> HRESULT {
            let c = &*(this as *const TestReaderCb);
            let (m, cv) = &*c.log;
            m.lock().unwrap().samples.push((hr, idx, flags, ts, !sample.is_null()));
            cv.notify_all();
            S_OK
        }
        unsafe extern "win64" fn rcb_on_flush(this: usize, idx: u32) -> HRESULT {
            let c = &*(this as *const TestReaderCb);
            let (m, cv) = &*c.log;
            m.lock().unwrap().flushes.push(idx);
            cv.notify_all();
            S_OK
        }
        unsafe extern "win64" fn rcb_on_event(this: usize, idx: u32, ev: *mut c_void) -> HRESULT {
            let mut met = 0u32;
            let _ = com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0);
            let c = &*(this as *const TestReaderCb);
            let (m, cv) = &*c.log;
            m.lock().unwrap().events.push((idx, met));
            cv.notify_all();
            S_OK
        }
        static RCB_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
        let rcb_vtbl = RCB_VTBL.get_or_init(|| {
            register_vtable([
                rcb_qi as *const () as usize,
                rcb_add as *const () as usize,
                rcb_rel as *const () as usize,
                rcb_on_read as *const () as usize,
                rcb_on_flush as *const () as usize,
                rcb_on_event as *const () as usize,
            ])
        });

        let log = Arc::new((Mutex::new(AsyncLog::default()), Condvar::new()));
        let cb = Box::into_raw(Box::new(TestReaderCb {
            vtbl: rcb_vtbl.as_ptr(),
            refs: AtomicU32::new(1),
            log: Arc::clone(&log),
        })) as *mut c_void;

        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        assert_eq!(com_call_slot(mt, 24, (&MF_MT_MAJOR_TYPE as *const Guid) as u64, (&MF_MEDIA_TYPE_VIDEO as *const Guid) as u64, 0), S_OK);
        assert_eq!(com_call_slot(mt, 24, (&MF_MT_SUBTYPE as *const Guid) as u64, (&MF_VIDEO_FORMAT_NV12 as *const Guid) as u64, 0), S_OK);

        let mut out_mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut out_mt), S_OK);
        assert_eq!(com_call_slot(out_mt, 24, (&MF_MT_MAJOR_TYPE as *const Guid) as u64, (&MF_MEDIA_TYPE_VIDEO as *const Guid) as u64, 0), S_OK);
        assert_eq!(com_call_slot(out_mt, 24, (&MF_MT_SUBTYPE as *const Guid) as u64, (&MF_VIDEO_FORMAT_RGB32 as *const Guid) as u64, 0), S_OK);

        let src = create_mock_reader_source(
            vec![(
                0,
                mt,
                vec![
                    MockStreamEvent::Sample(make_sample_with_bytes(&[1], 0, 10, 5) as usize),
                    MockStreamEvent::Sample(make_sample_with_bytes(&[2], 0, 20, 5) as usize),
                ],
                vec![],
            )],
            MFMEDIASOURCE_CAN_SEEK,
        );

        let mut attrs: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut attrs, 2), S_OK);
        assert_eq!(
            com_call_slot(attrs, 27, (&MF_SOURCE_READER_ASYNC_CALLBACK as *const Guid) as u64, cb as usize as u64, 0),
            S_OK
        );

        assert_eq!(
            com_call_slot(
                attrs,
                21,
                (&MF_SOURCE_READER_DISCONNECT_MEDIASOURCE_ON_SHUTDOWN as *const Guid) as u64,
                1,
                0,
            ),
            S_OK
        );

        let mut reader: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            create_source_reader_from_media_source_ex(
                src as *mut c_void,
                attrs,
                &IID_IMFSourceReaderEx,
                &mut reader,
            ),
            S_OK
        );

        // Attach a 1-frame delay MFT so async EOS draining is also exercised!
        let mft = create_delay_mock_mft(out_mt, 1, false);
        assert_eq!(
            com_call_slot(reader, 14, MF_SOURCE_READER_FIRST_VIDEO_STREAM as u64, mft as usize as u64, 0),
            S_OK
        );

        let read_sample: unsafe extern "win64" fn(*mut c_void, u32, u32, *mut u32, *mut u32, *mut i64, *mut *mut c_void) -> HRESULT =
            vslot(reader, 9);
        let flush: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(reader, 10);

        // Async ReadSample rejects non-null output pointers with E_INVALIDARG
        let mut dummy = 0u32;
        assert_eq!(
            read_sample(reader, 0, 0, &mut dummy, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()),
            E_INVALIDARG
        );

        // Issue 3 sequential async reads: sample 10, drained tail sample 20, then EOS!
        for expected_count in 1..=3usize {
            assert_eq!(
                read_sample(
                    reader,
                    0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                S_OK
            );
            let (m, cv) = &*log;
            let mut g = m.lock().unwrap();
            let dl = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while g.samples.len() < expected_count {
                let rem = dl.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "timed out waiting for async OnReadSample #{expected_count}");
                let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                g = ng;
            }
        }
        {
            let g = log.0.lock().unwrap();
            assert_eq!(g.samples.len(), 3);
            assert_eq!(g.samples[0], (S_OK, 0, 0, 10, true));
            assert_eq!(g.samples[1], (S_OK, 0, 0, 20, true));
            assert_eq!(g.samples[2], (S_OK, 0, MF_SOURCE_READERF_ENDOFSTREAM, 0, false));
        }

        // Source notification event forwards to OnEvent(MF_SOURCE_READER_MEDIASOURCE, event)
        let src_eq = (*src).state.lock().unwrap().eq;
        queue_eq_var(src_eq, ME_BUFFERING_STARTED, std::ptr::null());
        {
            let (m, cv) = &*log;
            let mut g = m.lock().unwrap();
            let dl = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while g.events.is_empty() {
                let rem = dl.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "timed out waiting for async OnEvent");
                let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                g = ng;
            }
            assert_eq!(g.events[0], (MF_SOURCE_READER_MEDIASOURCE, ME_BUFFERING_STARTED));
        }

        // Invalid stream index Flush(999) MUST fail with MF_E_INVALIDSTREAMNUMBER WITHOUT
        // wedging SOURCE_READER_FLUSHING, so subsequent valid Flush(ALL_STREAMS) succeeds!
        assert_eq!(flush(reader, 999), MF_E_INVALIDSTREAMNUMBER);
        assert_eq!(flush(reader, MF_SOURCE_READER_ALL_STREAMS), S_OK);
        {
            let (m, cv) = &*log;
            let mut g = m.lock().unwrap();
            let dl = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while g.flushes.is_empty() {
                let rem = dl.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "timed out waiting for async OnFlush");
                let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                g = ng;
            }
            assert_eq!(g.flushes, vec![MF_SOURCE_READER_ALL_STREAMS]);
        }

        // Async SetCurrentPosition with heap-backed VT_LPWSTR PROPVARIANT must deep-copy via
        // PropVariantCopy so caller's PropVariantClear + AsyncOp::drop never double-free!
        {
            let set_pos: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT =
                vslot(reader, 8);
            let wide = crate::strings::to_wide_z("seek-marker");
            let buf_bytes = wide.len() * 2;
            let raw_str = crate::misc::ole32::CoTaskMemAlloc(buf_bytes) as *mut u16;
            assert!(!raw_str.is_null());
            std::ptr::copy_nonoverlapping(wide.as_ptr(), raw_str, wide.len());
            let mut pv_str = [0u8; 24];
            pv_str[0..2].copy_from_slice(&31u16.to_le_bytes()); // VT_LPWSTR
            pv_str[8..16].copy_from_slice(&(raw_str as usize).to_le_bytes());
            assert_eq!(set_pos(reader, &Guid::ZERO, pv_str.as_ptr()), S_OK);
            // Immediately free caller's copy while async seek runs on serial work queue!
            assert_eq!(crate::misc::ole32::PropVariantClear(pv_str.as_mut_ptr()), S_OK);
        }

        com_call_release(mft as *mut c_void);
        com_call_release(reader);
        assert_eq!((*src).shutdown_calls.load(Ordering::SeqCst), 0);
        com_call_release(attrs);
        com_call_release(src as *mut c_void);
        com_call_release(cb);
        com_call_release(mt);
        com_call_release(out_mt);
        assert_eq!(MFShutdown(), S_OK);
    }
}

#[test]
fn mf_topo_loader_evr_video_renderer_and_session_get_service_routing() {
    use super::source_reader::MFT_CATEGORY_VIDEO_DECODER;
    use super::topo_loader::{
        MF_CONNECT_AS_OPTIONAL, MF_E_TOPO_INVALID_OPTIONAL_NODE, MF_TOPONODE_CONNECT_METHOD,
        MF_TOPONODE_MEDIASTART,
    };
    use crate::misc::evr::{
        EvrSize, IID_IMFVideoDisplayControl, IID_IMFVideoMixerControl2, IID_IMFVideoRenderer,
        MR_VIDEO_ACCELERATION_SERVICE, MR_VIDEO_MIXER_SERVICE, MR_VIDEO_RENDER_SERVICE,
    };
    use crate::misc::mfplat::format_helpers::{
        MF_MEDIA_TYPE_VIDEO, MF_MT_FRAME_SIZE, MF_VIDEO_FORMAT_RGB32,
    };
    use crate::misc::mfplat::mft_enum::MftRegisterTypeInfo;
    use crate::misc::mfplat::{
        IID_IMFDXGIDeviceManager, MFTRegisterLocal, MFTUnregisterLocal,
    };
    use crate::types::{BOOL, FALSE, TRUE};

    unsafe {
        // 1. Export resolution checks
        for name in [
            "MFCreatePresentationClock",
            "MFCreateTopoLoader",
            "MFGetService",
            "MFShutdownObject",
            "MFGetTopoNodeCurrentType",
            "MFCreateVideoRenderer",
            "MFCreateVideoRendererActivate",
        ] {
            assert!(crate::lookup("mf.dll", name).is_some(), "missing mf.dll!{name}");
        }

        // 2. MFCreatePresentationClock & MFCreateVideoRenderer & MFGetService & MFShutdownObject
        let mut pclk: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreatePresentationClock(&mut pclk), S_OK);
        assert!(!pclk.is_null());

        let mut vr_sink: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateVideoRenderer(&IID_IMFMediaSink, &mut vr_sink), S_OK);
        assert!(!vr_sink.is_null());

        // Verify MFGetService routes all 3 EVR services cleanly
        let mut vdc: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFGetService(vr_sink, &MR_VIDEO_RENDER_SERVICE, &IID_IMFVideoDisplayControl, &mut vdc),
            S_OK
        );
        let mut mix_ctrl: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFGetService(vr_sink, &MR_VIDEO_MIXER_SERVICE, &IID_IMFVideoMixerControl2, &mut mix_ctrl),
            S_OK
        );
        let mut dxgi_dm: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFGetService(
                vr_sink,
                &MR_VIDEO_ACCELERATION_SERVICE,
                &IID_IMFDXGIDeviceManager,
                &mut dxgi_dm,
            ),
            S_OK
        );
        com_call_release(dxgi_dm);
        com_call_release(mix_ctrl);

        // Stream sink media type + PlaceMarker invalid arg + Flush aborts paused marker with E_ABORT
        let mut ss: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_slot(vr_sink, 7, 0, (&mut ss as *mut *mut c_void) as u64, 0), S_OK);
        assert_eq!(com_call_slot(vr_sink, 9, pclk as usize as u64, 0, 0), S_OK); // SetPresentationClock
        // Invalid marker type > 3 -> E_INVALIDARG
        assert_eq!(com_call_slot(ss, 11, 99, 0, 0), E_INVALIDARG);
        // Pause clock so PlaceMarker queues, then Flush aborts it with E_ABORT!
        let mut cs: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(vr_sink, &IID_IMFClockStateSink, &mut cs), S_OK);
        assert_eq!(com_call_slot(cs, 5, 0, 0, 0), S_OK); // OnClockPause
        assert_eq!(com_call_slot(ss, 11, 0, 0, 0), S_OK); // PlaceMarker(DEFAULT)
        assert_eq!(com_call_slot(ss, 12, 0, 0, 0), S_OK); // Flush
        // Drain ME_STREAM_SINK_PAUSED then verify ME_STREAM_SINK_MARKER has status E_ABORT
        let mut saw_aborted_marker = false;
        for _ in 0..4 {
            let mut ev: *mut c_void = std::ptr::null_mut();
            if com_call_slot(ss, 3, MF_EVENT_FLAG_NO_WAIT as u64, (&mut ev as *mut *mut c_void) as u64, 0) < 0 {
                break;
            }
            let mut met = 0u32;
            let mut status = S_OK;
            let _ = com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0);
            let _ = com_call_slot(ev, 35, (&mut status as *mut HRESULT) as u64, 0, 0);
            com_call_release(ev);
            if met == ME_STREAM_SINK_MARKER && status == (0x8000_4004u32 as HRESULT) {
                saw_aborted_marker = true;
            }
        }
        assert!(saw_aborted_marker, "Flush must abort queued EVR marker with E_ABORT");
        com_call_release(cs);
        com_call_release(ss);
        com_call_release(vdc);
        assert_eq!(MFShutdownObject(vr_sink), S_OK);
        com_call_release(vr_sink);
        com_call_release(pclk);

        // 3. MFCreateTopoLoader: validation, attribute propagation, activate resolution & MFT insertion!
        let mut loader: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopoLoader(&mut loader), S_OK);
        let load_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut *mut c_void, *mut c_void) -> HRESULT =
            vslot(loader, 3);

        // Empty topology -> MF_E_TOPO_UNSUPPORTED
        let mut empty_topo: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopology(&mut empty_topo), S_OK);
        let mut out_topo: *mut c_void = std::ptr::null_mut();
        assert_eq!(load_fn(loader, empty_topo, &mut out_topo, std::ptr::null_mut()), MF_E_TOPO_UNSUPPORTED);
        com_call_release(empty_topo);

        // Build custom compressed video subtype rejected by EVR mixer -> register local decoder MFT
        // producing RGB32 so IMFTopoLoader automatically splices a transform node!
        let custom_sub = guid("34363248-0000-0010-8000-00aa00389b71"); // H264 FourCC
        let mut h264_mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut h264_mt), S_OK);
        assert_eq!(com_call_slot(h264_mt, 24, (&MF_MT_MAJOR_TYPE as *const Guid) as u64, (&MF_MEDIA_TYPE_VIDEO as *const Guid) as u64, 0), S_OK);
        assert_eq!(com_call_slot(h264_mt, 24, (&MF_MT_SUBTYPE as *const Guid) as u64, (&custom_sub as *const Guid) as u64, 0), S_OK);
        assert_eq!(com_call_slot(h264_mt, 22, (&MF_MT_FRAME_SIZE as *const Guid) as u64, (1920u64 << 32) | 1080u64, 0), S_OK);

        let mut rgb32_mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut rgb32_mt), S_OK);
        assert_eq!(com_call_slot(rgb32_mt, 24, (&MF_MT_MAJOR_TYPE as *const Guid) as u64, (&MF_MEDIA_TYPE_VIDEO as *const Guid) as u64, 0), S_OK);
        assert_eq!(com_call_slot(rgb32_mt, 24, (&MF_MT_SUBTYPE as *const Guid) as u64, (&MF_VIDEO_FORMAT_RGB32 as *const Guid) as u64, 0), S_OK);

        // Register a local class factory creating DelayMockMft -> RGB32
        #[repr(C)]
        struct MftCf {
            vtbl: *const usize,
            refs: AtomicU32,
            out_mt: usize,
        }
        unsafe extern "win64" fn mcf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            write_null_out(ppv);
            if read_guid(riid).unwrap() == IID_IUnknown {
                (&*(this as *const MftCf)).refs.fetch_add(1, Ordering::AcqRel);
                *ppv = this as *mut c_void;
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe extern "win64" fn mcf_add(this: usize) -> u32 {
            (&*(this as *const MftCf)).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn mcf_rel(this: usize) -> u32 {
            let c = &*(this as *const MftCf);
            let p = c.refs.fetch_sub(1, Ordering::Release);
            if p == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                let boxed = Box::from_raw(this as *mut MftCf);
                com_call_release(boxed.out_mt as *mut c_void);
                0
            } else {
                p.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn mcf_create(this: usize, _outer: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            let c = &*(this as *const MftCf);
            let mft = create_delay_mock_mft(c.out_mt as *mut c_void, 0, false) as *mut c_void;
            let qhr = com_call_qi(mft, &read_guid(riid).unwrap(), ppv);
            com_call_release(mft);
            qhr
        }
        unsafe extern "win64" fn mcf_lock(_this: usize, _lock: BOOL) -> HRESULT {
            S_OK
        }
        static MCF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let mcf_vtbl = MCF_VTBL.get_or_init(|| {
            register_vtable([
                mcf_qi as *const () as usize,
                mcf_add as *const () as usize,
                mcf_rel as *const () as usize,
                mcf_create as *const () as usize,
                mcf_lock as *const () as usize,
            ])
        });
        com_call_add_ref(rgb32_mt);
        let cf = Box::into_raw(Box::new(MftCf {
            vtbl: mcf_vtbl.as_ptr(),
            refs: AtomicU32::new(1),
            out_mt: rgb32_mt as usize,
        })) as *mut c_void;

        let in_ti = MftRegisterTypeInfo {
            guid_major_type: MF_MEDIA_TYPE_VIDEO,
            guid_subtype: custom_sub,
        };
        let out_ti = MftRegisterTypeInfo {
            guid_major_type: MF_MEDIA_TYPE_VIDEO,
            guid_subtype: MF_VIDEO_FORMAT_RGB32,
        };
        let dec_name = crate::strings::to_wide_z("Test H264->RGB32 MFT");
        assert_eq!(
            MFTRegisterLocal(cf, &MFT_CATEGORY_VIDEO_DECODER, dec_name.as_ptr(), 0, 1, &in_ti, 1, &out_ti),
            S_OK
        );

        let mut sd: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateStreamDescriptor(0, 1, &h264_mt, &mut sd), S_OK);
        let mut h_sd: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_slot(sd, 34, (&mut h_sd as *mut *mut c_void) as u64, 0, 0), S_OK);
        assert_eq!(com_call_slot(h_sd, 6, h264_mt as usize as u64, 0, 0), S_OK);
        com_call_release(h_sd);

        let mut vr_act: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateVideoRendererActivate(0x7777, &mut vr_act), S_OK);

        let mut in_topo: *mut c_void = std::ptr::null_mut();
        let mut n_src: *mut c_void = std::ptr::null_mut();
        let mut n_out: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopology(&mut in_topo), S_OK);
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &mut n_src), S_OK);
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut n_out), S_OK);
        assert_eq!(com_call_slot(n_src, 27, (&MF_TOPONODE_STREAM_DESCRIPTOR as *const Guid) as u64, sd as usize as u64, 0), S_OK);
        assert_eq!(com_call_slot(n_out, 33, vr_act as usize as u64, 0, 0), S_OK);
        assert_eq!(com_call_slot(n_src, 40, 0, n_out as usize as u64, 0), S_OK);
        assert_eq!(com_call_slot(in_topo, 34, n_src as usize as u64, 0, 0), S_OK);
        assert_eq!(com_call_slot(in_topo, 34, n_out as usize as u64, 0, 0), S_OK);

        // Optional flag on output node must fail with MF_E_TOPO_INVALID_OPTIONAL_NODE
        assert_eq!(com_call_slot(n_out, 21, (&MF_TOPONODE_CONNECT_METHOD as *const Guid) as u64, MF_CONNECT_AS_OPTIONAL as u64, 0), S_OK);
        assert_eq!(load_fn(loader, in_topo, &mut out_topo, std::ptr::null_mut()), MF_E_TOPO_INVALID_OPTIONAL_NODE);
        assert_eq!(com_call_slot(n_out, 19, (&MF_TOPONODE_CONNECT_METHOD as *const Guid) as u64, 0, 0), S_OK); // DeleteItem

        // Full Load: activates EVR, defaults MEDIASTART=0 & STREAMID=0, splices decoder MFT -> 3 nodes!
        assert_eq!(load_fn(loader, in_topo, &mut out_topo, std::ptr::null_mut()), S_OK);
        let mut node_cnt = 0u16;
        assert_eq!(com_call_slot(out_topo, 36, (&mut node_cnt as *mut u16) as u64, 0, 0), S_OK);
        assert_eq!(node_cnt, 3, "IMFTopoLoader must insert transform node between H264 source and EVR sink");

        // Verify source node defaulted MEDIASTART=0 and output node resolved IMFStreamSink + 1920x1080 propagated!
        for i in 0..node_cnt {
            let mut n: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(out_topo, 37, i as u64, (&mut n as *mut *mut c_void) as u64, 0), S_OK);
            let mut ntype = 0u32;
            assert_eq!(com_call_slot(n, 35, (&mut ntype as *mut u32) as u64, 0, 0), S_OK);
            if ntype == MF_TOPOLOGY_SOURCESTREAM_NODE {
                let mut mstart = 99u64;
                assert_eq!(com_call_slot(n, 8, (&MF_TOPONODE_MEDIASTART as *const Guid) as u64, (&mut mstart as *mut u64) as u64, 0), S_OK);
                assert_eq!(mstart, 0);
                let mut cur_t: *mut c_void = std::ptr::null_mut();
                assert_eq!(MFGetTopoNodeCurrentType(n, 0, TRUE, &mut cur_t), S_OK);
                com_call_release(cur_t);
            } else if ntype == MF_TOPOLOGY_OUTPUT_NODE {
                let mut sid = 99u32;
                assert_eq!(com_call_slot(n, 7, (&MF_TOPONODE_STREAMID as *const Guid) as u64, (&mut sid as *mut u32) as u64, 0), S_OK);
                assert_eq!(sid, 0);
                let mut cur_t: *mut c_void = std::ptr::null_mut();
                assert_eq!(MFGetTopoNodeCurrentType(n, 0, FALSE, &mut cur_t), S_OK);
                let mut fsize = 0u64;
                assert_eq!(com_call_slot(cur_t, 8, (&MF_MT_FRAME_SIZE as *const Guid) as u64, (&mut fsize as *mut u64) as u64, 0), S_OK);
                assert_eq!((fsize >> 32, fsize & 0xFFFF_FFFF), (1920, 1080));
                com_call_release(cur_t);
                // Check EVR native video size updated to 1920x1080 (16:9)!
                let mut obj: *mut c_void = std::ptr::null_mut();
                assert_eq!(com_call_slot(n, 34, (&mut obj as *mut *mut c_void) as u64, 0, 0), S_OK);
                let mut vdc2: *mut c_void = std::ptr::null_mut();
                assert_eq!(MFGetService(obj, &MR_VIDEO_RENDER_SERVICE, &IID_IMFVideoDisplayControl, &mut vdc2), S_OK);
                let (mut nsz, mut nar) = (EvrSize::default(), EvrSize::default());
                assert_eq!(com_call_slot(vdc2, 3, (&mut nsz as *mut EvrSize) as u64, (&mut nar as *mut EvrSize) as u64, 0), S_OK);
                assert_eq!(nsz, EvrSize { cx: 1920, cy: 1080 });
                assert_eq!(nar, EvrSize { cx: 16, cy: 9 });
                let mut hwnd = 0usize;
                assert_eq!(com_call_slot(vdc2, 10, (&mut hwnd as *mut usize) as u64, 0, 0), S_OK);
                assert_eq!(hwnd, 0x7777);
                com_call_release(vdc2);
                com_call_release(obj);
            }
            com_call_release(n);
        }
        com_call_release(out_topo);
        com_call_release(in_topo);
        com_call_release(n_src);
        com_call_release(n_out);
        com_call_release(vr_act);
        com_call_release(sd);
        assert_eq!(MFTUnregisterLocal(cf), S_OK);
        com_call_release(cf);
        com_call_release(loader);

        // 4. End-to-end IMFMediaSession::GetService routing to EVR sink!
        let mut sess_src_sd: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateStreamDescriptor(0, 1, &rgb32_mt, &mut sess_src_sd), S_OK);
        let mut h_s: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_slot(sess_src_sd, 34, (&mut h_s as *mut *mut c_void) as u64, 0, 0), S_OK);
        assert_eq!(com_call_slot(h_s, 6, rgb32_mt as usize as u64, 0, 0), S_OK);
        com_call_release(h_s);

        let src_sess = create_mock_reader_source(vec![(0, rgb32_mt, vec![], vec![])], 0);
        let mut pd_sess: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_slot(src_sess as *mut c_void, 8, (&mut pd_sess as *mut *mut c_void) as u64, 0, 0), S_OK);

        let mut vr_act2: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateVideoRendererActivate(0x8888, &mut vr_act2), S_OK);
        let mut topo2: *mut c_void = std::ptr::null_mut();
        let mut s_node: *mut c_void = std::ptr::null_mut();
        let mut o_node: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopology(&mut topo2), S_OK);
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &mut s_node), S_OK);
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut o_node), S_OK);
        assert_eq!(com_call_slot(s_node, 27, (&MF_TOPONODE_SOURCE as *const Guid) as u64, src_sess as usize as u64, 0), S_OK);
        assert_eq!(com_call_slot(s_node, 27, (&MF_TOPONODE_PRESENTATION_DESCRIPTOR as *const Guid) as u64, pd_sess as usize as u64, 0), S_OK);
        assert_eq!(com_call_slot(s_node, 27, (&MF_TOPONODE_STREAM_DESCRIPTOR as *const Guid) as u64, sess_src_sd as usize as u64, 0), S_OK);
        assert_eq!(com_call_slot(o_node, 33, vr_act2 as usize as u64, 0, 0), S_OK);
        assert_eq!(com_call_slot(s_node, 40, 0, o_node as usize as u64, 0), S_OK);
        assert_eq!(com_call_slot(topo2, 34, s_node as usize as u64, 0, 0), S_OK);
        assert_eq!(com_call_slot(topo2, 34, o_node as usize as u64, 0, 0), S_OK);

        let mut sess: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
        assert_eq!(com_call_slot(sess, 7, 0, topo2 as usize as u64, 0), S_OK); // SetTopology

        // Wait for MESessionTopologySet so current_topology is installed
        let mut ev_set: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_slot(sess, 3, 0, (&mut ev_set as *mut *mut c_void) as u64, 0), S_OK);
        com_call_release(ev_set);

        let mut sess_vdc: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFGetService(sess, &MR_VIDEO_RENDER_SERVICE, &IID_IMFVideoDisplayControl, &mut sess_vdc),
            S_OK
        );
        let mut got_w = 0usize;
        assert_eq!(com_call_slot(sess_vdc, 10, (&mut got_w as *mut usize) as u64, 0, 0), S_OK);
        assert_eq!(got_w, 0x8888);
        com_call_release(sess_vdc);

        let mut sess_mix: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFGetService(sess, &MR_VIDEO_MIXER_SERVICE, &IID_IMFVideoMixerControl2, &mut sess_mix),
            S_OK
        );
        com_call_release(sess_mix);

        // Unknown service still returns MF_E_UNSUPPORTED_SERVICE
        let mut bad_svc: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFGetService(sess, &Guid::ZERO, &IID_IUnknown, &mut bad_svc),
            MF_E_UNSUPPORTED_SERVICE
        );
        let _ = IID_IMFVideoRenderer;

        // Deep tee node chain (> 32 hops) must fail cleanly with MF_E_INVALIDREQUEST (no stack overflow)
        let mut tees = Vec::new();
        for _ in 0..35 {
            let mut t: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateTopologyNode(super::MF_TOPOLOGY_TEE_NODE, &mut t), S_OK);
            if let Some(&prev) = tees.last() {
                assert_eq!(com_call_slot(prev, 40, 0, t as usize as u64, 0), S_OK);
            }
            tees.push(t);
        }
        let mut tee_mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFGetTopoNodeCurrentType(*tees.last().unwrap(), 0, TRUE, &mut tee_mt),
            crate::misc::mfplat::MF_E_INVALIDREQUEST
        );
        for t in tees {
            com_call_release(t);
        }

        assert_eq!(com_call_slot(sess, 13, 0, 0, 0), S_OK); // Shutdown
        com_call_release(sess);
        for p in [topo2, s_node, o_node, vr_act2, pd_sess, sess_src_sd, src_sess as *mut c_void, h264_mt, rgb32_mt] {
            com_call_release(p);
        }
    }
}

#[test]
fn reader_audio_attributes_skip_format_specific_values() {
    use crate::misc::mfplat::format_helpers::{
        MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
        MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_CHANNEL_MASK, MF_MT_AUDIO_NUM_CHANNELS,
        MF_MT_AUDIO_SAMPLES_PER_BLOCK, MF_MT_AUDIO_SAMPLES_PER_SECOND,
        MF_MT_AUDIO_VALID_BITS_PER_SAMPLE,
    };
    use crate::misc::mfplat::MF_E_ATTRIBUTENOTFOUND;
    unsafe {
        let mut src = std::ptr::null_mut();
        let mut dst = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut src), S_OK);
        assert_eq!(MFCreateMediaType(&mut dst), S_OK);
        let independent = [
            (MF_MT_AUDIO_NUM_CHANNELS, 2u32),
            (MF_MT_AUDIO_BITS_PER_SAMPLE, 16),
            (MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000),
        ];
        let format_specific = [
            MF_MT_AUDIO_BLOCK_ALIGNMENT,
            MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
            MF_MT_AUDIO_CHANNEL_MASK,
            MF_MT_AUDIO_SAMPLES_PER_BLOCK,
            MF_MT_AUDIO_VALID_BITS_PER_SAMPLE,
        ];
        for (key, value) in &independent {
            assert_eq!(
                com_call_slot(src, 21, key as *const Guid as u64, *value as u64, 0),
                S_OK
            );
        }
        for key in &format_specific {
            assert_eq!(
                com_call_slot(src, 21, key as *const Guid as u64, 42, 0),
                S_OK
            );
        }
        // The negotiated output format takes priority over an input value.
        assert_eq!(
            com_call_slot(
                dst,
                21,
                &MF_MT_AUDIO_BITS_PER_SAMPLE as *const Guid as u64,
                32,
                0
            ),
            S_OK
        );
        source_reader::update_media_type_from_upstream(dst, src, false);
        for (key, value) in &independent {
            let mut actual = 0u32;
            assert_eq!(
                com_call_slot(
                    dst,
                    7,
                    key as *const Guid as u64,
                    &mut actual as *mut u32 as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                actual,
                if *key == MF_MT_AUDIO_BITS_PER_SAMPLE {
                    32
                } else {
                    *value
                }
            );
        }
        for key in &format_specific {
            assert_eq!(
                com_call_slot(dst, 3, key as *const Guid as u64, 0, 0),
                MF_E_ATTRIBUTENOTFOUND
            );
        }
        assert_eq!(com_call_release(dst), 0);
        assert_eq!(com_call_release(src), 0);
    }
}

#[test]
fn empty_collection_supports_sparse_insertion_and_reference_transfer() {
    use crate::misc::mfplat::E_UNEXPECTED;
    use crate::types::E_POINTER;
    unsafe {
        assert_eq!(create_collection(std::ptr::null_mut()), E_POINTER);
        let mut buf = [0u64; 2];
        let out = buf.as_mut_ptr().cast::<u8>().add(1).cast::<*mut c_void>();
        assert_eq!(create_collection(out), S_OK);
        let collection = out.read_unaligned();
        let mut item = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut item), S_OK);
        let mut count = 99u32;
        assert_eq!(
            com_call_slot(collection, 3, &mut count as *mut u32 as u64, 0, 0),
            S_OK
        );
        assert_eq!(count, 0);
        assert_eq!(com_call_slot(collection, 7, 2, item as u64, 0), S_OK);
        assert_eq!(
            com_call_slot(collection, 3, &mut count as *mut u32 as u64, 0, 0),
            S_OK
        );
        assert_eq!(count, 3);
        assert_eq!(com_call_slot(collection, 4, 3, out as u64, 0), E_INVALIDARG);
        assert_eq!(out.read_unaligned(), collection);
        assert_eq!(com_call_slot(collection, 4, 0, out as u64, 0), E_UNEXPECTED);
        assert!(out.read_unaligned().is_null());
        assert_eq!(com_call_slot(collection, 6, 0, out as u64, 0), S_OK);
        assert!(out.read_unaligned().is_null());
        assert_eq!(com_call_slot(collection, 4, 1, out as u64, 0), S_OK);
        assert_eq!(out.read_unaligned(), item);
        assert_eq!(com_call_release(item), 2);
        assert_eq!(com_call_slot(collection, 6, 1, out as u64, 0), S_OK);
        assert_eq!(out.read_unaligned(), item);
        assert_eq!(com_call_release(item), 1);
        assert_eq!(com_call_slot(collection, 5, item as u64, 0, 0), S_OK);
        assert_eq!(com_call_slot(collection, 8, 0, 0, 0), S_OK);
        assert_eq!(com_call_release(item), 0);
        assert_eq!(com_call_release(collection), 0);
    }
}

#[test]
fn collection_get_element_survives_reentrant_clear_in_addref() {
    use crate::com::{com_release, ComObj};
    struct Probe {
        collection: *mut c_void,
        reenter: AtomicBool,
    }
    unsafe extern "win64" fn add_ref(this: *mut ComObj<Probe>) -> u32 {
        let probe = ComObj::inner(this);
        if probe.reenter.swap(false, Ordering::SeqCst) {
            let _ = com_call_slot(probe.collection, 8, 0, 0, 0);
        }
        ComObj::add_ref(this)
    }
    unsafe {
        let mut collection = std::ptr::null_mut();
        assert_eq!(create_collection(&mut collection), S_OK);
        let vt = register_vtable([
            0,
            add_ref as *const () as usize,
            com_release::<Probe> as *const () as usize,
        ]);
        let item = ComObj::new(
            vt.as_ptr(),
            Probe {
                collection,
                reenter: AtomicBool::new(false),
            },
        );
        assert_eq!(com_call_slot(collection, 5, item as u64, 0, 0), S_OK);
        assert_eq!(com_call_release(item.cast()), 1);
        ComObj::inner(item).reenter.store(true, Ordering::SeqCst);
        let mut got: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            com_call_slot(collection, 4, 0, &mut got as *mut *mut c_void as u64, 0),
            S_OK
        );
        assert_eq!(got, item.cast());
        let mut count = 1u32;
        assert_eq!(
            com_call_slot(collection, 3, &mut count as *mut u32 as u64, 0, 0),
            S_OK
        );
        assert_eq!(count, 0);
        assert_eq!(com_call_release(got), 0);
        assert_eq!(com_call_release(collection), 0);
    }
}

#[test]
fn reader_from_media_source_export_rejects_null_inputs() {
    use crate::misc::mfreadwrite::MFCreateSourceReaderFromMediaSource;
    use crate::types::E_POINTER;
    unsafe {
        assert!(crate::lookup("mfreadwrite.dll", "MFCreateSourceReaderFromMediaSource").is_some());
        let null = std::ptr::null_mut();
        assert_eq!(
            MFCreateSourceReaderFromMediaSource(null, null, std::ptr::null_mut()),
            E_POINTER
        );
        let mut out = [u64::MAX; 2];
        let slot = out.as_mut_ptr().cast::<u8>().add(1).cast::<*mut c_void>();
        assert_eq!(
            MFCreateSourceReaderFromMediaSource(null, null, slot),
            E_INVALIDARG
        );
        assert!(slot.read_unaligned().is_null());
    }
}

#[test]
fn simple_type_handler_preserves_identity_and_compares_format_only() {
    use crate::misc::mfplat::format_helpers::{
        MF_MEDIA_TYPE_AUDIO, MF_MEDIA_TYPE_VIDEO, MF_MT_FRAME_SIZE, MF_VIDEO_FORMAT_NV12,
    };
    use crate::misc::mfplat::{
        IID_IMFMediaTypeHandler, MF_E_ATTRIBUTENOTFOUND, MF_E_NOT_INITIALIZED, MF_E_NO_MORE_TYPES,
    };
    use crate::types::E_POINTER;
    unsafe {
        assert!(crate::lookup("mf.dll", "MFCreateSimpleTypeHandler").is_some());
        assert_eq!(MFCreateSimpleTypeHandler(std::ptr::null_mut()), E_POINTER);
        let mut buf = [0u64; 2];
        let out = buf.as_mut_ptr().cast::<u8>().add(1).cast::<*mut c_void>();
        assert_eq!(MFCreateSimpleTypeHandler(out), S_OK);
        let handler = out.read_unaligned();
        assert_eq!(com_call_qi(handler, &IID_IMFMediaTypeHandler, out), S_OK);
        assert_eq!(out.read_unaligned(), handler);
        assert_eq!(com_call_release(handler), 1);
        assert_eq!(
            com_call_slot(handler, 3, 0, out as u64, 0),
            0xC00D_36BBu32 as HRESULT
        );
        assert!(out.read_unaligned().is_null());
        assert_eq!(com_call_slot(handler, 4, 0, 0, 0), E_POINTER);
        assert_eq!(com_call_slot(handler, 4, out as u64, 0, 0), S_OK);
        assert_eq!(out.cast::<u32>().read_unaligned(), 1);
        assert_eq!(
            com_call_slot(handler, 5, 1, out as u64, 0),
            MF_E_NO_MORE_TYPES
        );
        assert_eq!(com_call_slot(handler, 7, out as u64, 0, 0), S_OK);
        assert!(out.read_unaligned().is_null());
        let mut major = Guid::ZERO;
        assert_eq!(
            com_call_slot(handler, 8, &mut major as *mut Guid as u64, 0, 0),
            MF_E_NOT_INITIALIZED
        );
        let mut current = std::ptr::null_mut();
        let mut candidate = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut current), S_OK);
        assert_eq!(MFCreateMediaType(&mut candidate), S_OK);
        assert_eq!(com_call_slot(handler, 6, current as u64, 0, 0), S_OK);
        assert_eq!(
            com_call_slot(handler, 8, &mut major as *mut Guid as u64, 0, 0),
            MF_E_ATTRIBUTENOTFOUND
        );
        assert_eq!(
            com_call_slot(handler, 3, candidate as u64, out as u64, 0),
            E_INVALIDARG
        );
        let set_guid = |mt, key: &Guid, value: &Guid| {
            assert_eq!(
                com_call_slot(
                    mt,
                    24,
                    key as *const Guid as u64,
                    value as *const Guid as u64,
                    0
                ),
                S_OK
            );
        };
        set_guid(current, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
        set_guid(candidate, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO);
        assert_eq!(
            com_call_slot(handler, 8, &mut major as *mut Guid as u64, 0, 0),
            S_OK
        );
        assert_eq!(major, MF_MEDIA_TYPE_VIDEO);
        assert_eq!(
            com_call_slot(handler, 3, candidate as u64, out as u64, 0),
            E_FAIL
        );
        set_guid(candidate, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
        assert_eq!(
            com_call_slot(handler, 3, candidate as u64, out as u64, 0),
            S_OK
        );
        set_guid(candidate, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_NV12);
        assert_eq!(
            com_call_slot(handler, 3, candidate as u64, out as u64, 0),
            E_FAIL
        );
        set_guid(current, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_NV12);
        assert_eq!(
            com_call_slot(
                current,
                22,
                &MF_MT_FRAME_SIZE as *const Guid as u64,
                (4 << 32) | 4,
                0
            ),
            S_OK
        );
        assert_eq!(
            com_call_slot(handler, 3, candidate as u64, out as u64, 0),
            S_OK
        );
        assert!(out.read_unaligned().is_null());
        assert_eq!(com_call_slot(handler, 5, 0, out as u64, 0), S_OK);
        assert_eq!(out.read_unaligned(), current);
        assert_eq!(com_call_release(current), 2);
        assert_eq!(com_call_slot(handler, 6, 0, 0, 0), S_OK);
        assert_eq!(com_call_release(current), 0);
        assert_eq!(com_call_release(candidate), 0);
        assert_eq!(com_call_release(handler), 0);
    }
}

#[test]
fn protected_environment_checks_deselected_streams() {
    use crate::types::{E_POINTER, S_FALSE};
    unsafe {
        assert!(crate::lookup("mf.dll", "MFRequireProtectedEnvironment").is_some());
        assert_eq!(
            MFRequireProtectedEnvironment(std::ptr::null_mut()),
            E_POINTER
        );
        let mut mt = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let mut streams = [std::ptr::null_mut(); 2];
        for (i, sd) in streams.iter_mut().enumerate() {
            assert_eq!(MFCreateStreamDescriptor(i as u32, 1, &mt, sd), S_OK);
        }
        let mut pd = std::ptr::null_mut();
        assert_eq!(
            MFCreatePresentationDescriptor(2, streams.as_ptr(), &mut pd),
            S_OK
        );
        assert_eq!(MFRequireProtectedEnvironment(pd), S_FALSE);
        let key = &super::media_helpers::MF_SD_PROTECTED as *const Guid as u64;
        assert_eq!(com_call_slot(streams[1], 21, key, 1, 0), S_OK);
        assert_eq!(com_call_slot(pd, 35, 1, 0, 0), S_OK);
        assert_eq!(MFRequireProtectedEnvironment(pd), S_OK);
        assert_eq!(com_call_slot(pd, 36, 1, 0, 0), S_OK);
        assert_eq!(MFRequireProtectedEnvironment(pd), S_OK);
        assert_eq!(com_call_slot(streams[1], 21, key, 0, 0), S_OK);
        assert_eq!(MFRequireProtectedEnvironment(pd), S_FALSE);
        assert_eq!(com_call_release(pd), 0);
        for sd in streams {
            assert_eq!(com_call_release(sd), 0);
        }
        assert_eq!(com_call_release(mt), 0);
    }
}

#[test]
fn sequencer_segment_offset_supports_unaligned_propvariant_copy_and_clear() {
    use crate::misc::ole32::{PropVariantClear, PropVariantCopy};
    use crate::types::E_POINTER;
    unsafe {
        assert!(crate::lookup("mf.dll", "MFCreateSequencerSegmentOffset").is_some());
        assert_eq!(
            MFCreateSequencerSegmentOffset(0, 0, std::ptr::null_mut()),
            E_POINTER
        );
        let mut buf = [0u64; 4];
        let pv = buf.as_mut_ptr().cast::<u8>().add(1);
        assert_eq!(MFCreateSequencerSegmentOffset(42, -9876543210, pv), S_OK);
        assert_eq!(pv.cast::<u16>().read_unaligned(), 13);
        let obj = pv.add(8).cast::<*mut c_void>().read_unaligned();
        assert!(!obj.is_null());
        let mut held = std::ptr::null_mut();
        assert_eq!(com_call_qi(obj, &IID_IUnknown, &mut held), S_OK);
        assert_eq!(held, obj);
        let mut copy = [0u8; 24];
        assert_eq!(PropVariantCopy(copy.as_mut_ptr(), pv), S_OK);
        assert_eq!(PropVariantClear(pv), S_OK);
        assert_eq!(PropVariantClear(copy.as_mut_ptr()), S_OK);
        assert_eq!(com_call_release(held), 0);
    }
}

#[test]
fn reader_rejects_missing_com_results_without_leaking_source() {
    use crate::com::{com_add_ref, com_release, ComObj};
    use crate::misc::mfplat::E_UNEXPECTED;
    use crate::misc::mfreadwrite::MFCreateSourceReaderFromMediaSource;

    // Reuse a single test COM object for the source and presentation descriptor.
    // Each stage exercises a different bad result from a guest-supplied method.
    type Probe = ComObj<u32>;
    unsafe extern "win64" fn qi(
        this: *mut Probe,
        _: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if *Probe::inner(this) == 0 {
            out.write_unaligned(std::ptr::null_mut());
        } else {
            Probe::add_ref(this);
            out.write_unaligned(this.cast());
        }
        S_OK
    }
    unsafe extern "win64" fn get_pd(this: *mut Probe, out: *mut *mut c_void) -> HRESULT {
        if *Probe::inner(this) == 1 {
            out.write_unaligned(std::ptr::null_mut());
        } else {
            Probe::add_ref(this);
            out.write_unaligned(this.cast());
        }
        S_OK
    }
    unsafe extern "win64" fn count(_: *mut Probe, out: *mut u32) -> HRESULT {
        out.write_unaligned(u32::MAX);
        S_OK
    }
    unsafe extern "win64" fn get_sd(
        this: *mut Probe,
        _: u32,
        _: *mut i32,
        out: *mut *mut c_void,
    ) -> HRESULT {
        out.write_unaligned(std::ptr::null_mut());
        if *Probe::inner(this) == 2 {
            S_OK
        } else {
            E_FAIL
        }
    }
    unsafe {
        let mut vt = [0usize; 35];
        vt[0] = qi as *const () as usize;
        vt[1] = com_add_ref::<u32> as *const () as usize;
        vt[2] = com_release::<u32> as *const () as usize;
        vt[8] = get_pd as *const () as usize;
        vt[33] = count as *const () as usize;
        vt[34] = get_sd as *const () as usize;
        let vt = register_vtable(vt);
        for stage in 0..4 {
            let src = Probe::new(vt.as_ptr(), stage);
            let mut out = src.cast();
            assert_eq!(
                MFCreateSourceReaderFromMediaSource(src.cast(), std::ptr::null_mut(), &mut out),
                if stage < 3 { E_UNEXPECTED } else { E_FAIL },
            );
            assert!(out.is_null());
            assert_eq!(com_call_release(src.cast()), 0);
        }
    }
}

// IMFTransform behavior from Wine 12.0-rc2 dlls/mf/tests/transform.c,
// test_sample_copier and test_sample_copier_output_processing.
// Copyright 2017 Nikolay Sivov and 2022 Rémi Bernon for CodeWeavers.
// LGPL-2.1-or-later.
unsafe fn copier_video_type(width: u32, height: u32) -> *mut c_void {
    use crate::misc::mfplat::format_helpers::{
        MF_MEDIA_TYPE_VIDEO, MF_MT_FRAME_SIZE, MF_VIDEO_FORMAT_RGB32,
    };
    let mut mt = std::ptr::null_mut();
    assert_eq!(MFCreateMediaType(&mut mt), S_OK);
    for (key, value) in [
        (MF_MT_MAJOR_TYPE, MF_MEDIA_TYPE_VIDEO),
        (MF_MT_SUBTYPE, MF_VIDEO_FORMAT_RGB32),
    ] {
        assert_eq!(
            com_call_slot(
                mt,
                24,
                &key as *const Guid as u64,
                &value as *const Guid as u64,
                0
            ),
            S_OK
        );
    }
    let size = ((width as u64) << 32) | height as u64;
    assert_eq!(
        com_call_slot(mt, 22, &MF_MT_FRAME_SIZE as *const Guid as u64, size, 0),
        S_OK
    );
    mt
}

unsafe fn configured_copier() -> *mut c_void {
    let mut mft = std::ptr::null_mut();
    assert_eq!(MFCreateSampleCopierMFT(&mut mft), S_OK);
    let mt = copier_video_type(16, 16);
    assert_eq!(com_call_slot(mft, 15, 0, mt as u64, 0), S_OK);
    assert_eq!(com_call_slot(mft, 16, 0, mt as u64, 0), S_OK);
    assert_eq!(com_call_release(mt), 0);
    mft
}

unsafe fn copier_process_output(mft: *mut c_void, sample: *mut c_void) -> HRESULT {
    use super::source_reader::MftOutputDataBuffer;
    // Deliberately unaligned MFT_OUTPUT_DATA_BUFFER and DWORD status. Preserve
    // the caller's stream ID, sample pointer, and padding bytes.
    let mut wire = [0xabu8; 34];
    let buf = wire.as_mut_ptr().add(1).cast::<MftOutputDataBuffer>();
    buf.write_unaligned(MftOutputDataBuffer {
        dw_stream_id: 0,
        _pad0: 0x11223344,
        p_sample: sample,
        dw_status: u32::MAX,
        _pad1: 0x55667788,
        p_events: std::ptr::null_mut(),
    });
    let mut status = [0xcdu8; 6];
    let pstatus = status.as_mut_ptr().add(1);
    let hr = com_call_slot_raw(mft, 25, &[0, 1, buf as u64, pstatus as u64]).unwrap() as HRESULT;
    let got = buf.read_unaligned();
    assert_eq!(
        (got.dw_stream_id, got.p_sample, got.dw_status),
        (0, sample, 0)
    );
    assert_eq!((got._pad0, got._pad1), (0x11223344, 0x55667788));
    assert!(got.p_events.is_null());
    assert_eq!((wire[0], wire[33]), (0xab, 0xab));
    assert_eq!(status, [0xcd, 0, 0, 0, 0, 0xcd]);
    hr
}

unsafe fn copier_first_buffer(sample: *mut c_void) -> *mut c_void {
    let mut buffer: *mut c_void = std::ptr::null_mut();
    assert_eq!(
        com_call_slot(sample, 40, 0, &mut buffer as *mut *mut c_void as u64, 0),
        S_OK
    );
    buffer
}

#[test]
fn sample_copier_negotiates_independent_video_types_and_reports_limits() {
    use super::source_reader::{IID_IMFTransform, MF_E_TRANSFORM_TYPE_NOT_SET};
    use crate::misc::mfplat::format_helpers::{MF_MEDIA_TYPE_AUDIO, MF_MEDIA_TYPE_VIDEO};
    use crate::misc::mfplat::{MF_E_ATTRIBUTENOTFOUND, MF_E_INVALIDMEDIATYPE, MF_E_NO_MORE_TYPES};
    use crate::types::{E_NOTIMPL, E_POINTER};
    unsafe {
        assert!(crate::lookup("mf.dll", "MFCreateSampleCopierMFT").is_some());
        assert_eq!(MFCreateSampleCopierMFT(std::ptr::null_mut()), E_POINTER);
        let mut storage = [0xabu64; 2];
        let out = storage
            .as_mut_ptr()
            .cast::<u8>()
            .add(1)
            .cast::<*mut c_void>();
        assert_eq!(MFCreateSampleCopierMFT(out), S_OK);
        let mft = out.read_unaligned();
        assert_eq!(com_call_qi(mft, &IID_IMFTransform, out), S_OK);
        assert_eq!(out.read_unaligned(), mft);
        assert_eq!(com_call_release(mft), 1);
        assert_eq!(com_call_qi(mft, &Guid::ZERO, out), E_NOINTERFACE);
        assert!(out.read_unaligned().is_null());

        let mut limits = [0u32; 4];
        let ptrs = [0, 1, 2, 3].map(|i| limits.as_mut_ptr().add(i) as u64);
        assert_eq!(com_call_slot_raw(mft, 3, &ptrs).unwrap() as HRESULT, S_OK);
        assert_eq!(limits, [1; 4]);
        limits.fill(0);
        assert_eq!(com_call_slot(mft, 4, ptrs[0], ptrs[1], 0), S_OK);
        assert_eq!(limits, [1, 1, 0, 0]);
        for slot in [5, 9, 10, 11, 12, 21, 22] {
            assert_eq!(
                com_call_slot_raw(mft, slot, &[0, 0, 0, 0]).unwrap() as HRESULT,
                E_NOTIMPL
            );
        }
        assert_eq!(com_call_slot(mft, 8, out as u64, 0, 0), S_OK);
        let attrs = out.read_unaligned();
        let dynamic = guid("53476a11-3f13-49fb-ac42-ee2733c96741");
        let mut value = 0u32;
        let value_ptr = &mut value as *mut u32 as u64;
        assert_eq!(
            com_call_slot(attrs, 7, &dynamic as *const Guid as u64, value_ptr, 0),
            S_OK
        );
        assert_eq!(value, 1);
        com_call_release(attrs);

        for (index, major) in [(0, MF_MEDIA_TYPE_VIDEO), (1, MF_MEDIA_TYPE_AUDIO)] {
            assert_eq!(com_call_slot(mft, 13, 0, index, out as u64), S_OK);
            let partial = out.read_unaligned();
            let mut got = Guid::ZERO;
            assert_eq!(
                com_call_slot(partial, 33, &mut got as *mut Guid as u64, 0, 0),
                S_OK
            );
            assert_eq!(got, major);
            assert_eq!(
                com_call_slot(mft, 15, 0, partial as u64, 1),
                if index == 0 {
                    MF_E_ATTRIBUTENOTFOUND
                } else {
                    E_NOTIMPL
                }
            );
            assert_eq!(com_call_release(partial), 0);
        }
        assert_eq!(com_call_slot(mft, 13, 0, 2, out as u64), MF_E_NO_MORE_TYPES);
        assert_eq!(com_call_slot(mft, 14, 0, 0, out as u64), MF_E_NO_MORE_TYPES);
        for slot in [13, 14] {
            assert_eq!(
                com_call_slot(mft, slot, 1, 0, out as u64),
                MF_E_INVALIDSTREAMNUMBER
            );
        }
        let mt = copier_video_type(16, 16);
        assert_eq!(com_call_slot(mft, 15, 0, mt as u64, 1), S_OK);
        assert_eq!(
            com_call_slot(mft, 17, 0, out as u64, 0),
            MF_E_TRANSFORM_TYPE_NOT_SET
        );
        assert_eq!(com_call_slot(mft, 16, 0, mt as u64, 0), S_OK);
        let mut info = [0xefu8; 26];
        let p = info.as_mut_ptr().add(1);
        assert_eq!(com_call_slot(mft, 6, 0, p as u64, 0), S_OK);
        assert_eq!(info[1..25], [0; 24]);
        assert_eq!(com_call_slot(mft, 7, 0, p as u64, 0), S_OK);
        assert_eq!(p.add(4).cast::<u32>().read_unaligned(), 1024);
        assert_eq!(
            com_call_slot(mft, 19, 0, value_ptr, 0),
            MF_E_TRANSFORM_TYPE_NOT_SET
        );
        assert_eq!(com_call_slot(mft, 15, 0, mt as u64, 0), S_OK);
        assert_eq!(
            com_call_slot(mft, 18, 0, out as u64, 0),
            MF_E_TRANSFORM_TYPE_NOT_SET
        );
        assert_eq!(
            com_call_slot(mft, 20, value_ptr, 0, 0),
            MF_E_TRANSFORM_TYPE_NOT_SET
        );
        assert_eq!(com_call_slot(mft, 6, 0, p as u64, 0), S_OK);
        assert_eq!(p.add(12).cast::<u32>().read_unaligned(), 1024);
        assert_eq!((info[0], info[25]), (0xef, 0xef));
        assert_eq!(com_call_slot(mft, 14, 0, 0, out as u64), S_OK);
        let available = out.read_unaligned();
        assert_ne!(available, mt);
        assert_eq!(com_call_slot(available, 35, mt as u64, value_ptr, 0), S_OK);
        assert_eq!(com_call_slot(available, 20, 0, 0, 0), S_OK);
        assert_eq!(com_call_release(available), 0);
        assert_eq!(com_call_slot(mft, 14, 0, 1, out as u64), MF_E_NO_MORE_TYPES);
        assert_eq!(com_call_slot(mft, 17, 0, out as u64, 0), S_OK);
        let current = out.read_unaligned();
        assert_eq!(com_call_slot(current, 35, mt as u64, value_ptr, 0), S_OK);
        assert_eq!(com_call_release(current), 0);
        let mismatch = copier_video_type(8, 16);
        assert_eq!(
            com_call_slot(mft, 16, 0, mismatch as u64, 1),
            MF_E_INVALIDMEDIATYPE
        );
        assert_eq!(com_call_release(mismatch), 0);
        assert_eq!(com_call_slot(mft, 16, 0, mt as u64, 0), S_OK);
        assert_eq!(com_call_slot(mft, 16, 0, 0, 1), S_OK);
        assert_eq!(com_call_slot(mft, 18, 0, out as u64, 0), S_OK);
        com_call_release(out.read_unaligned());
        assert_eq!(com_call_slot(mft, 16, 0, 0, 0), S_OK);
        assert_eq!(
            com_call_slot(mft, 18, 0, out as u64, 0),
            MF_E_TRANSFORM_TYPE_NOT_SET
        );
        assert_eq!(com_call_release(mt), 0);
        assert_eq!(com_call_release(mft), 0);
    }
}

#[test]
fn sample_copier_copies_current_length_metadata_and_multiple_buffers() {
    use super::source_reader::MF_E_TRANSFORM_NEED_MORE_INPUT;
    use crate::misc::mfplat::{MF_E_ATTRIBUTENOTFOUND, MF_E_NOTACCEPTING};
    unsafe {
        let mft = configured_copier();
        let input = make_sample_with_bytes(&[1, 2, 3, 4], 123, -10, 2);
        let extra = make_sample_with_bytes(&[5, 6], 0, 0, 0);
        let buf = copier_first_buffer(extra);
        assert_eq!(com_call_slot(input, 42, buf as u64, 0, 0), S_OK);
        com_call_release(buf);
        com_call_release(extra);
        let dest = make_sample_with_bytes(&[0xcc; 16], 0, 0, 0);
        let clean_point = guid("9cdf01d8-a0f0-43ba-b077-eaa06cbd728a");
        let discontinuity = guid("9cdf01d9-a0f0-43ba-b077-eaa06cbd728a");
        let key = &clean_point as *const Guid as u64;
        let old = &discontinuity as *const Guid as u64;
        assert_eq!(com_call_slot(input, 21, key, 1, 0), S_OK);
        assert_eq!(com_call_slot(dest, 21, old, 1, 0), S_OK);
        let mut value = 0u32;
        let p = &mut value as *mut u32 as u64;
        assert_eq!(com_call_slot(mft, 19, 0, p, 0), S_OK);
        assert_eq!(value, 1);
        assert_eq!(com_call_slot(mft, 20, p, 0, 0), S_OK);
        assert_eq!(value, 0);
        assert_eq!(
            com_call_slot(mft, 24, 1, input as u64, 0),
            MF_E_INVALIDSTREAMNUMBER
        );
        assert_eq!(com_call_slot(mft, 24, 0, input as u64, 0), S_OK);
        assert_eq!(
            com_call_slot(mft, 24, 0, input as u64, 0),
            MF_E_NOTACCEPTING
        );
        assert_eq!(com_call_add_ref(input), 3);
        assert_eq!(com_call_release(input), 2);
        assert_eq!(com_call_slot(mft, 19, 0, p, 0), S_OK);
        assert_eq!(value, 0);
        assert_eq!(com_call_slot(mft, 20, p, 0, 0), S_OK);
        assert_eq!(value, 1);
        assert_eq!(
            com_call_slot_raw(mft, 25, &[0, 0, 0, 0]).unwrap() as HRESULT,
            E_INVALIDARG
        );
        assert_eq!(
            copier_process_output(mft, std::ptr::null_mut()),
            E_INVALIDARG
        );
        assert_eq!(copier_process_output(mft, dest), S_OK);
        assert_eq!(com_call_release(input), 0);
        assert_eq!(
            copier_process_output(mft, dest),
            MF_E_TRANSFORM_NEED_MORE_INPUT
        );
        assert_eq!(com_call_slot(dest, 7, key, p, 0), S_OK);
        assert_eq!(value, 1);
        assert_eq!(com_call_slot(dest, 7, old, p, 0), MF_E_ATTRIBUTENOTFOUND);
        assert_eq!(com_call_slot(dest, 33, p, 0, 0), S_OK);
        assert_eq!(value, 123);
        for (slot, expected) in [(35, -10), (37, 2)] {
            let mut got = 0i64;
            assert_eq!(
                com_call_slot(dest, slot, &mut got as *mut i64 as u64, 0, 0),
                S_OK
            );
            assert_eq!(got, expected);
        }
        let buf = copier_first_buffer(dest);
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut capacity = 0u32;
        assert_eq!(
            com_call_slot(
                buf,
                3,
                &mut ptr as *mut *mut u8 as u64,
                &mut capacity as *mut u32 as u64,
                p
            ),
            S_OK
        );
        assert_eq!((capacity, value), (16, 6));
        assert_eq!(
            std::slice::from_raw_parts(ptr, 7),
            &[1, 2, 3, 4, 5, 6, 0xcc]
        );
        assert_eq!(com_call_slot(buf, 4, 0, 0, 0), S_OK);
        com_call_release(buf);
        assert_eq!(com_call_release(dest), 0);
        assert_eq!(com_call_release(mft), 0);
    }
}

#[test]
fn sample_copier_releases_input_on_flush_copy_failure_and_destruction() {
    use super::source_reader::{
        MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH, MF_E_TRANSFORM_NEED_MORE_INPUT,
    };
    unsafe {
        let mft = configured_copier();
        let input = make_sample_with_bytes(&[1, 2, 3, 4], 0, 73, 14);
        let short = make_sample_with_bytes(&[0xdd; 2], 0, 0, 0);
        assert_eq!(com_call_slot(mft, 24, 0, input as u64, 0), S_OK);
        assert_eq!(
            com_call_slot(mft, 23, MFT_MESSAGE_COMMAND_FLUSH as u64, 0, 0),
            S_OK
        );
        assert_eq!(
            copier_process_output(mft, short),
            MF_E_TRANSFORM_NEED_MORE_INPUT
        );
        assert_eq!(com_call_slot(mft, 24, 0, input as u64, 0), S_OK);
        assert_eq!(
            com_call_slot(mft, 23, MFT_MESSAGE_COMMAND_DRAIN as u64, 0, 0),
            S_OK
        );
        assert_eq!(copier_process_output(mft, short), 0xc00d36bbu32 as HRESULT);
        assert_eq!(com_call_release(short), 0);
        assert_eq!(
            copier_process_output(mft, input),
            MF_E_TRANSFORM_NEED_MORE_INPUT
        );

        // A second sample sharing the same buffer has no time or duration.
        // Keep those destination fields intact while copying the zero flags.
        let mut timeless = std::ptr::null_mut();
        assert_eq!(MFCreateSample(&mut timeless), S_OK);
        let buf = copier_first_buffer(input);
        assert_eq!(com_call_slot(timeless, 42, buf as u64, 0, 0), S_OK);
        com_call_release(buf);
        assert_eq!(com_call_slot(input, 34, 19, 0, 0), S_OK);
        assert_eq!(com_call_slot(mft, 24, 0, timeless as u64, 0), S_OK);
        assert_eq!(copier_process_output(mft, input), S_OK);
        assert_eq!(com_call_release(timeless), 0);
        for (slot, expected) in [(35, 73), (37, 14)] {
            let mut got = 0i64;
            assert_eq!(
                com_call_slot(input, slot, &mut got as *mut i64 as u64, 0, 0),
                S_OK
            );
            assert_eq!(got, expected);
        }
        let mut flags = u32::MAX;
        assert_eq!(
            com_call_slot(input, 33, &mut flags as *mut u32 as u64, 0, 0),
            S_OK
        );
        assert_eq!(flags, 0);
        assert_eq!(com_call_slot(mft, 24, 0, input as u64, 0), S_OK);
        assert_eq!(com_call_release(mft), 0);
        assert_eq!(com_call_release(input), 0);
    }
}

#[test]
fn sample_copier_runs_in_reader_transform_chain() {
    use super::source_reader::{
        IID_IMFSourceReaderEx, MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    };
    use crate::misc::mfreadwrite::MFCreateSourceReaderFromMediaSource;
    unsafe {
        let mt = copier_video_type(16, 16);
        let input = make_sample_with_bytes(&[17, 29, 37, 53], 0, 150, 20);
        com_call_add_ref(input);
        let src = create_mock_reader_source(
            vec![(
                41,
                mt,
                vec![MockStreamEvent::Sample(input as usize)],
                vec![],
            )],
            0,
        );
        let mut reader = std::ptr::null_mut();
        assert_eq!(
            MFCreateSourceReaderFromMediaSource(src.cast(), std::ptr::null_mut(), &mut reader),
            S_OK
        );
        let mut ex = std::ptr::null_mut();
        assert_eq!(com_call_qi(reader, &IID_IMFSourceReaderEx, &mut ex), S_OK);
        let mut copier = std::ptr::null_mut();
        assert_eq!(MFCreateSampleCopierMFT(&mut copier), S_OK);
        let index = MF_SOURCE_READER_FIRST_VIDEO_STREAM as u64;
        assert_eq!(com_call_slot(ex, 14, index, copier as u64, 0), S_OK);
        com_call_release(copier);

        let mut actual = u32::MAX;
        let mut flags = u32::MAX;
        let mut timestamp = 0i64;
        let mut output: *mut c_void = std::ptr::null_mut();
        let args = [
            index,
            0,
            &mut actual as *mut u32 as u64,
            &mut flags as *mut u32 as u64,
            &mut timestamp as *mut i64 as u64,
            &mut output as *mut *mut c_void as u64,
        ];
        assert_eq!(
            com_call_slot_raw(reader, 9, &args).unwrap() as HRESULT,
            S_OK
        );
        assert_eq!((actual, flags, timestamp), (0, 0, 150));
        assert!(!output.is_null());
        assert_ne!(output, input);
        let buf = copier_first_buffer(output);
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut len = 0u32;
        assert_eq!(
            com_call_slot(
                buf,
                3,
                &mut ptr as *mut *mut u8 as u64,
                0,
                &mut len as *mut u32 as u64
            ),
            S_OK
        );
        assert_eq!(len, 4);
        assert_eq!(std::slice::from_raw_parts(ptr, 4), &[17, 29, 37, 53]);
        assert_eq!(com_call_slot(buf, 4, 0, 0, 0), S_OK);
        com_call_release(buf);
        com_call_release(output);
        com_call_release(input);
        assert_eq!(
            com_call_slot_raw(reader, 9, &args).unwrap() as HRESULT,
            S_OK
        );
        assert_eq!(
            flags & MF_SOURCE_READERF_ENDOFSTREAM,
            MF_SOURCE_READERF_ENDOFSTREAM
        );
        assert!(output.is_null());
        assert_eq!(com_call_release(ex), 1);
        assert_eq!(com_call_release(reader), 0);
        assert_eq!((*src).shutdown_calls.load(Ordering::SeqCst), 1);
        com_call_release(src.cast());
        com_call_release(mt);
    }
}

#[test]
fn collection_handles_sparse_dword_indices_without_wrapping_counts() {
    use crate::misc::mfplat::E_UNEXPECTED;
    use crate::types::E_OUTOFMEMORY;
    unsafe {
        let mut coll = std::ptr::null_mut();
        let mut mt = std::ptr::null_mut();
        assert_eq!(create_collection(&mut coll), S_OK);
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        let last = u32::MAX as u64 - 1;
        assert_eq!(com_call_slot(coll, 7, last - 1, mt as u64, 0), S_OK);
        assert_eq!(com_call_slot(coll, 7, 0, 0, 0), S_OK);
        let mut count = 0u32;
        assert_eq!(
            com_call_slot(coll, 3, &mut count as *mut u32 as u64, 0, 0),
            S_OK
        );
        assert_eq!(count, u32::MAX);
        assert_eq!(com_call_slot(coll, 5, mt as u64, 0, 0), E_OUTOFMEMORY);
        assert_eq!(com_call_slot(coll, 7, u32::MAX as u64, 0, 0), E_OUTOFMEMORY);
        let mut result = mt;
        let out = &mut result as *mut *mut c_void as u64;
        assert_eq!(com_call_slot(coll, 4, last - 1, out, 0), E_UNEXPECTED);
        assert!(result.is_null());
        assert_eq!(com_call_slot(coll, 4, last, out, 0), S_OK);
        assert_eq!(result, mt);
        assert_eq!(com_call_release(result), 2);
        assert_eq!(com_call_slot(coll, 6, 0, out, 0), S_OK);
        assert!(result.is_null());
        assert_eq!(com_call_slot(coll, 6, last, out, 0), E_INVALIDARG);
        assert_eq!(com_call_slot(coll, 6, last - 1, out, 0), S_OK);
        assert_eq!(result, mt);
        assert_eq!(com_call_release(result), 1);
        assert_eq!(com_call_release(mt), 0);
        assert_eq!(com_call_slot(coll, 8, 0, 0, 0), S_OK);
        assert_eq!(
            com_call_slot(coll, 3, &mut count as *mut u32 as u64, 0, 0),
            S_OK
        );
        assert_eq!(count, 0);
        assert_eq!(com_call_release(coll), 0);
    }
}

#[test]
fn reader_uses_first_native_type_and_disconnects_before_first_read() {
    use super::source_reader::{
        MF_SOURCE_READER_DISCONNECT_MEDIASOURCE_ON_SHUTDOWN, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    };
    use crate::misc::mfreadwrite::MFCreateSourceReaderFromMediaSource;
    unsafe {
        // The descriptor advertises one native type but has no current type.
        let mt = copier_video_type(16, 16);
        let src = create_mock_reader_source_with_current(vec![(51, mt, vec![], vec![])], 0, false);
        let mut attrs = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut attrs, 1), S_OK);
        assert_eq!(
            com_call_slot(
                attrs,
                21,
                &MF_SOURCE_READER_DISCONNECT_MEDIASOURCE_ON_SHUTDOWN as *const Guid as u64,
                1,
                0
            ),
            S_OK
        );
        let mut reader = std::ptr::null_mut();
        assert_eq!(
            MFCreateSourceReaderFromMediaSource(src.cast(), attrs, &mut reader),
            S_OK
        );
        com_call_release(attrs);
        let mut current: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            com_call_slot(
                reader,
                6,
                MF_SOURCE_READER_FIRST_VIDEO_STREAM as u64,
                &mut current as *mut *mut c_void as u64,
                0
            ),
            S_OK
        );
        assert_ne!(current, mt);
        let mut equal_flags = 0u32;
        assert_eq!(
            com_call_slot(
                current,
                35,
                mt as u64,
                &mut equal_flags as *mut u32 as u64,
                0
            ),
            S_OK
        );
        assert_eq!(com_call_release(current), 0);
        assert_eq!(com_call_release(reader), 0);
        assert_eq!((*src).stop_calls.load(Ordering::SeqCst), 1);
        assert_eq!((*src).shutdown_calls.load(Ordering::SeqCst), 0);
        com_call_release(src.cast());
        com_call_release(mt);
    }
}

#[test]
fn reader_add_transform_requires_output_and_preserves_aliased_type() {
    use super::source_reader::IID_IMFSourceReaderEx;
    use crate::misc::mfplat::MF_E_INVALIDMEDIATYPE;
    use crate::misc::mfreadwrite::MFCreateSourceReaderFromMediaSource;
    unsafe {
        let mt = copier_video_type(16, 16);
        let src = create_mock_reader_source(vec![(19, mt, vec![], vec![])], 0);
        let mut reader = std::ptr::null_mut();
        assert_eq!(
            MFCreateSourceReaderFromMediaSource(src.cast(), std::ptr::null_mut(), &mut reader),
            S_OK
        );
        let mut ex = std::ptr::null_mut();
        assert_eq!(com_call_qi(reader, &IID_IMFSourceReaderEx, &mut ex), S_OK);

        let rejecting = create_delay_mock_mft(mt, 0, false);
        (*rejecting).state.lock().unwrap().reject_output = true;
        assert_eq!(
            com_call_slot(ex, 14, 0, rejecting as u64, 0),
            MF_E_INVALIDMEDIATYPE
        );
        assert_eq!(com_call_release(rejecting.cast()), 0);
        let mut attached: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            com_call_slot_raw(ex, 16, &[0, 0, 0, &mut attached as *mut *mut c_void as u64]).unwrap()
                as HRESULT,
            MF_E_INVALIDINDEX
        );
        assert!(attached.is_null());

        // The mock retains the exact input type pointer as its output type.
        // Publishing that output must not clear the input attributes in place.
        let passthrough = create_delay_mock_mft(mt, 0, false);
        assert_eq!(com_call_slot(ex, 14, 0, passthrough as u64, 0), S_OK);
        let mut current: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            com_call_slot(reader, 6, 0, &mut current as *mut *mut c_void as u64, 0),
            S_OK
        );
        let mut flags = 0u32;
        assert_eq!(
            com_call_slot(current, 35, mt as u64, &mut flags as *mut u32 as u64, 0),
            S_OK
        );
        com_call_release(current);
        assert_eq!(com_call_slot(ex, 15, 0, 0, 0), S_OK);
        assert_eq!(com_call_release(passthrough.cast()), 0);
        assert_eq!(com_call_release(ex), 1);
        assert_eq!(com_call_release(reader), 0);
        com_call_release(src.cast());
        com_call_release(mt);
    }
}

pub(super) unsafe fn transcode_test_encoder(ty: *mut c_void) -> *mut c_void {
    create_delay_mock_mft(ty, 0, false).cast()
}

pub(super) unsafe fn delayed_writer_test_encoder(ty: *mut c_void) -> *mut c_void {
    create_delay_mock_mft(ty, 1, true).cast()
}

#[test]
fn transcode_audio_types_enumerates_a_registered_encoder() {
    use crate::com::{com_add_ref, com_release, qi_helper, register_vtable_once, ComObj};
    use crate::misc::mfplat::format_helpers::MF_MEDIA_TYPE_AUDIO;
    use crate::misc::mfplat::mft_enum::{MftRegisterTypeInfo, MFT_ENUM_FLAG_LOCALMFT};
    use crate::misc::mfplat::{MFTRegisterLocal, MFTUnregisterLocal};
    use std::ptr::{null, null_mut};

    unsafe extern "win64" fn qi(
        this: *mut ComObj<ComPtr>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[guid("00000001-0000-0000-c000-000000000046")])
    }
    unsafe extern "win64" fn create(
        this: *mut ComObj<ComPtr>,
        _outer: *mut c_void,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let ty = ComObj::inner(this);
        let encoder = transcode_test_encoder(ty.as_ptr());
        let hr = com_call_qi(encoder, iid, out);
        com_call_release(encoder);
        hr
    }
    unsafe extern "win64" fn lock(_this: *mut ComObj<ComPtr>, _lock: BOOL) -> HRESULT {
        S_OK
    }
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let vtable = register_vtable_once(&VTABLE, || [
        qi as *const () as usize,
        com_add_ref::<ComPtr> as *const () as usize,
        com_release::<ComPtr> as *const () as usize,
        create as *const () as usize,
        lock as *const () as usize,
    ]);
    unsafe {
        let subtype = guid("a82168ea-65cb-4d38-8966-fef4b9c490d7");
        let ty = receive_com(|p| MFCreateMediaType(p)).unwrap();
        for (key, value) in [(MF_MT_MAJOR_TYPE, MF_MEDIA_TYPE_AUDIO), (MF_MT_SUBTYPE, subtype)] {
            assert_eq!(
                com_call_slot(ty.as_ptr(), 24, &key as *const Guid as u64, &value as *const Guid as u64, 0),
                S_OK
            );
        }
        let factory = ComObj::new(vtable, ty);
        let output = MftRegisterTypeInfo {
            guid_major_type: MF_MEDIA_TYPE_AUDIO,
            guid_subtype: subtype,
        };
        let name = crate::strings::to_wide_z("Test audio encoder");
        assert_eq!(
            MFTRegisterLocal(factory.cast(), &transcode::CATEGORY_AUDIO_ENCODER,
                name.as_ptr(), 0, 0, null(), 1, &output),
            S_OK
        );
        let result = receive_com(|p| MFTranscodeGetAudioOutputAvailableTypes(
            &subtype, MFT_ENUM_FLAG_LOCALMFT, null_mut(), p
        ));
        let hr = MFTUnregisterLocal(factory.cast());
        ComObj::release(factory);
        assert_eq!(hr, S_OK);
        let types = result.unwrap();
        let mut count = 0u32;
        assert_eq!(com_call_slot(types.as_ptr(), 3, &mut count as *mut u32 as u64, 0, 0), S_OK);
        assert_eq!(count, 1);
        let first = receive_com(|p| com_call_slot(types.as_ptr(), 4, 0, p as u64, 0)).unwrap();
        drop(types);
        let mut got = Guid::ZERO;
        assert_eq!(
            com_call_slot(first.as_ptr(), 10, &MF_MT_SUBTYPE as *const Guid as u64, &mut got as *mut Guid as u64, 0),
            S_OK
        );
        assert_eq!(got, subtype);
    }
}
