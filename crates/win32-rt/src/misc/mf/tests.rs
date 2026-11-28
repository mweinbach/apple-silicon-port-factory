//! Unit tests for `mf.dll` (`IMFTopologyNode`, `IMFTopology`, `IMFCollection`,
//! `MFCreateSampleGrabberSinkActivate`, `IMFPresentationClock`, `IMFMediaSession`).

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::*;
use crate::com::{
    com_call_qi, com_call_release, com_call_slot, guid, read_guid, register_vtable, write_null_out,
    Guid, IID_IUnknown,
};
use crate::misc::mfplat::{
    IID_IMFActivate, IID_IMFCollection, IID_IMFGetService, IID_IMFMediaEventGenerator,
    IID_IMFShutdown, MFCreateAttributes, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MF_EVENT_FLAG_NO_WAIT, MF_E_INVALIDINDEX, MF_E_INVALIDREQUEST, MF_E_INVALIDSTREAMNUMBER,
    MF_E_INVALIDTYPE, MF_E_INVALID_STATE_TRANSITION, MF_E_NOT_FOUND, MF_E_NO_CLOCK, MF_E_SHUTDOWN,
    MF_E_STREAMSINKS_FIXED, MF_E_UNSUPPORTED_SERVICE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, HRESULT, S_OK};

unsafe fn vslot<F: Copy>(obj: *mut c_void, idx: usize) -> F {
    let vt = std::ptr::read_unaligned(obj as *const *const usize);
    std::mem::transmute_copy(&std::ptr::read_unaligned(vt.add(idx)))
}

#[test]
fn topology_nodes_connections_cycle_rejection_collections_and_clone() {
    unsafe {
        assert!(crate::lookup("mf.dll", "MFCreateTopologyNode").is_some());
        assert!(crate::lookup("mf.dll", "MFCreateTopology").is_some());

        // Invalid node type rejected honestly.
        let mut bad: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopologyNode(99, &mut bad), E_INVALIDARG);
        assert!(bad.is_null());

        let mut src_node: *mut c_void = std::ptr::null_mut();
        let mut xform_node: *mut c_void = std::ptr::null_mut();
        let mut out_node: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &mut src_node), S_OK);
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_TRANSFORM_NODE, &mut xform_node), S_OK);
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut out_node), S_OK);

        // Node types, unique TOPOIDs, object get/set, preferred media types.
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

        // Connect src -> xform -> out; reject invalid directions and cycles.
        assert_eq!(connect_out(src_node, 0, xform_node, 0), S_OK);
        assert_eq!(connect_out(xform_node, 0, out_node, 0), S_OK);
        assert_eq!(connect_out(out_node, 0, xform_node, 1), MF_E_INVALIDTYPE);
        assert_eq!(connect_out(xform_node, 1, src_node, 0), MF_E_INVALIDTYPE);
        assert_eq!(connect_out(xform_node, 0, xform_node, 0), E_INVALIDARG);

        // Cycle check: xform -> xform2 -> xform must be rejected with E_INVALIDARG.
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

        // IMFTopology: AddNode, GetNodeCount (u16), GetNode (u16), GetNodeByID, collections, CloneFrom.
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
        assert_eq!(t_add(topo, src_node), E_INVALIDARG); // duplicate rejected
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

        // Source & Output IMFCollection queries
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

        // CloneFrom reproduces nodes, TOPOIDs, and edges independently.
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

        // RemoveNode disconnects edges and decrements count.
        assert_eq!(t_rem(topo, xform_node), S_OK);
        assert_eq!(t_cnt(topo, &mut w_cnt), S_OK);
        assert_eq!(w_cnt, 2);
        assert_eq!(get_out(src_node, 0, &mut down, &mut down_in), MF_E_NOT_FOUND);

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
    samples: Vec<(Guid, u32, i64, i64, Vec<u8>)>,
}

#[repr(C)]
struct TestGrabberCallback {
    vtbl: *const usize,
    refs: AtomicU32,
    log: Arc<Mutex<GrabberLog>>,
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
    (&*(this as *const TestGrabberCallback)).log.lock().unwrap().started += 1;
    S_OK
}
unsafe extern "win64" fn gcb_on_stop(this: usize, _sys: i64) -> HRESULT {
    (&*(this as *const TestGrabberCallback)).log.lock().unwrap().stopped += 1;
    S_OK
}
unsafe extern "win64" fn gcb_on_pause(this: usize, _sys: i64) -> HRESULT {
    (&*(this as *const TestGrabberCallback)).log.lock().unwrap().paused += 1;
    S_OK
}
unsafe extern "win64" fn gcb_on_restart(this: usize, _sys: i64) -> HRESULT {
    (&*(this as *const TestGrabberCallback)).log.lock().unwrap().restarted += 1;
    S_OK
}
unsafe extern "win64" fn gcb_on_rate(_this: usize, _sys: i64, _rate: f32) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn gcb_on_set_clock(this: usize, _clk: *mut c_void) -> HRESULT {
    (&*(this as *const TestGrabberCallback)).log.lock().unwrap().clock_set += 1;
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
    cb.log.lock().unwrap().samples.push((g, flags, time, dur, data));
    S_OK
}
unsafe extern "win64" fn gcb_on_shutdown(this: usize) -> HRESULT {
    (&*(this as *const TestGrabberCallback)).log.lock().unwrap().shutdown += 1;
    S_OK
}

fn make_grabber_callback() -> (*mut c_void, Arc<Mutex<GrabberLog>>) {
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
    let log = Arc::new(Mutex::new(GrabberLog::default()));
    let ptr = Box::into_raw(Box::new(TestGrabberCallback {
        vtbl: vtbl.as_ptr(),
        refs: AtomicU32::new(1),
        log: Arc::clone(&log),
    })) as *mut c_void;
    (ptr, log)
}

#[test]
fn sample_grabber_sink_activate_process_sample_and_media_session_lifecycle() {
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

        // Activate IMFMediaSink, inspect stream sink, feed a real IMFSample, verify callback receives bytes.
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
        let get_clk: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vslot(sink, 9);

        let mut chars = 0u32;
        assert_eq!(get_chars(sink, &mut chars), S_OK);
        assert_ne!(chars & MEDIASINK_FIXED_STREAMS, 0);
        let mut dummy_ss: *mut c_void = std::ptr::null_mut();
        assert_eq!(add_ss(sink, 1, mt, &mut dummy_ss), MF_E_STREAMSINKS_FIXED);
        let mut ss_cnt = 0u32;
        assert_eq!(get_ss_cnt(sink, &mut ss_cnt), S_OK);
        assert_eq!(ss_cnt, 1);
        let mut no_clk: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_clk(sink, &mut no_clk), MF_E_NO_CLOCK);
        assert_eq!(get_ss_idx(sink, 1, &mut dummy_ss), MF_E_INVALIDINDEX);
        assert_eq!(get_ss_id(sink, 7, &mut dummy_ss), MF_E_INVALIDSTREAMNUMBER);

        let mut stream: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_ss_idx(sink, 0, &mut stream), S_OK);
        let st_get_sink: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vslot(stream, 7);
        let st_get_id: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(stream, 8);
        let st_get_mth: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vslot(stream, 9);
        let st_proc: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vslot(stream, 10);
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

        // Feed a real IMFSample with payload bytes [0xDE, 0xAD, 0xBE, 0xEF].
        let mut sample: *mut c_void = std::ptr::null_mut();
        let mut buf: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateSample(&mut sample), S_OK);
        assert_eq!(MFCreateMemoryBuffer(16, &mut buf), S_OK);
        let buf_lock: unsafe extern "win64" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32) -> HRESULT = vslot(buf, 3);
        let buf_unlock: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(buf, 4);
        let buf_set_len: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(buf, 6);
        let mut raw_ptr: *mut u8 = std::ptr::null_mut();
        assert_eq!(buf_lock(buf, &mut raw_ptr, std::ptr::null_mut(), std::ptr::null_mut()), S_OK);
        std::ptr::copy_nonoverlapping([0xDEu8, 0xAD, 0xBE, 0xEF].as_ptr(), raw_ptr, 4);
        assert_eq!(buf_unlock(buf), S_OK);
        assert_eq!(buf_set_len(buf, 4), S_OK);
        assert_eq!(com_call_slot(sample, 34, 0x3, 0, 0), S_OK); // SetSampleFlags
        assert_eq!(com_call_slot(sample, 36, 10_000, 0, 0), S_OK); // SetSampleTime
        assert_eq!(com_call_slot(sample, 38, 333_333, 0, 0), S_OK); // SetSampleDuration
        assert_eq!(com_call_slot(sample, 42, buf as u64, 0, 0), S_OK); // AddBuffer
        assert_eq!(st_proc(stream, sample), S_OK);

        {
            let g = log.lock().unwrap();
            assert_eq!(g.samples.len(), 1);
            assert_eq!(g.samples[0], (video_major, 0x3, 10_000, 333_333, vec![0xDE, 0xAD, 0xBE, 0xEF]));
        }

        // PlaceMarker emits MEStreamSinkMarker on the stream sink's event queue.
        assert_eq!(st_marker(stream, 0, std::ptr::null(), std::ptr::null()), S_OK);
        let mut mev: *mut c_void = std::ptr::null_mut();
        assert_eq!(st_get_ev(stream, MF_EVENT_FLAG_NO_WAIT, &mut mev), S_OK);
        let mut met = 0u32;
        assert_eq!(com_call_slot(mev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
        assert_eq!(met, ME_STREAM_SINK_MARKER);
        com_call_release(mev);

        com_call_release(buf);
        com_call_release(sample);
        com_call_release(stream);
        com_call_release(sink);

        // 2. Wire the SampleGrabberSinkActivate into an IMFTopology -> IMFMediaSession!
        let mut out_node: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut out_node), S_OK);
        assert_eq!(com_call_slot(out_node, 33, act as u64, 0, 0), S_OK); // SetObject(act)

        let mut topo: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateTopology(&mut topo), S_OK);
        assert_eq!(com_call_slot(topo, 34, out_node as u64, 0, 0), S_OK); // AddNode
        let mut topo_id = 0u64;
        assert_eq!(com_call_slot(topo, 33, (&mut topo_id as *mut u64) as u64, 0, 0), S_OK);

        let mut sess: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaSession(std::ptr::null_mut(), &mut sess), S_OK);
        assert!(!sess.is_null());

        // QI checks: IMFMediaEventGenerator, IMFMediaSession, IMFGetService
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

        // Before SetTopology: Pause fails with invalid state transition, GetFullTopology(CURRENT) fails.
        assert_eq!(s_pause(sess), MF_E_INVALID_STATE_TRANSITION);
        let mut full_t: *mut c_void = std::ptr::null_mut();
        assert_eq!(s_get_full(sess, MFSESSION_GETFULLTOPOLOGY_CURRENT, 0, &mut full_t), MF_E_INVALIDREQUEST);

        // SetTopology activates SampleGrabberSink, attaches presentation clock, emits MESessionTopologyStatus(READY).
        assert_eq!(s_set_topo(sess, 0, topo), S_OK);
        assert!(log.lock().unwrap().clock_set >= 1);

        let mut caps = 0u32;
        assert_eq!(s_get_caps(sess, &mut caps), S_OK);
        assert_eq!(caps, MFSESSIONCAP_START | MFSESSIONCAP_PAUSE);

        assert_eq!(s_get_full(sess, MFSESSION_GETFULLTOPOLOGY_CURRENT, 0, &mut full_t), S_OK);
        assert_eq!(full_t, topo);
        com_call_release(full_t);
        assert_eq!(s_get_full(sess, 0, topo_id, &mut full_t), S_OK);
        assert_eq!(full_t, topo);
        com_call_release(full_t);

        let mut ev: *mut c_void = std::ptr::null_mut();
        assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), S_OK);
        assert_eq!(com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
        assert_eq!(met, ME_SESSION_TOPOLOGY_STATUS);
        let mut topo_st = 0u32;
        assert_eq!(
            com_call_slot(
                ev,
                7,
                (&MF_EVENT_TOPOLOGY_STATUS as *const Guid) as u64,
                (&mut topo_st as *mut u32) as u64,
                0
            ),
            S_OK
        );
        assert_eq!(topo_st, MF_TOPOSTATUS_READY);
        com_call_release(ev);

        // Start -> emits STARTED_SOURCE + MESessionStarted and triggers OnClockStart on grabber!
        let mut pv_start = [0u8; 24];
        std::ptr::write_unaligned(pv_start.as_mut_ptr() as *mut u16, 20u16); // VT_I8
        std::ptr::write_unaligned(pv_start.as_mut_ptr().add(8) as *mut i64, 5_000_000);
        assert_eq!(s_start(sess, &Guid::ZERO, pv_start.as_ptr()), S_OK);
        assert_eq!(log.lock().unwrap().started, 1);

        // Presentation clock reports running state and time >= 5_000_000 (100ns units).
        let mut clk: *mut c_void = std::ptr::null_mut();
        assert_eq!(s_get_clk(sess, &mut clk), S_OK);
        let mut pclk: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(clk, &IID_IMFPresentationClock, &mut pclk), S_OK);
        let mut cstate = 0u32;
        assert_eq!(com_call_slot(pclk, 6, 0, (&mut cstate as *mut u32) as u64, 0), S_OK);
        assert_eq!(cstate, 1); // RUNNING
        let mut ctime = 0i64;
        assert_eq!(com_call_slot(pclk, 10, (&mut ctime as *mut i64) as u64, 0, 0), S_OK);
        assert!(ctime >= 5_000_000);
        com_call_release(pclk);
        com_call_release(clk);

        // Drain STARTED_SOURCE and MESessionStarted.
        assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), S_OK);
        assert_eq!(com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
        assert_eq!(met, ME_SESSION_TOPOLOGY_STATUS);
        com_call_release(ev);
        assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), S_OK);
        assert_eq!(com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
        assert_eq!(met, ME_SESSION_STARTED);
        com_call_release(ev);

        // Pause -> Start(VT_EMPTY resume -> OnClockRestart) -> Stop -> ClearTopologies -> Close -> Shutdown.
        assert_eq!(s_pause(sess), S_OK);
        assert_eq!(log.lock().unwrap().paused, 1);
        assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), S_OK);
        assert_eq!(com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
        assert_eq!(met, ME_SESSION_PAUSED);
        com_call_release(ev);

        let pv_empty = [0u8; 24];
        assert_eq!(s_start(sess, std::ptr::null(), pv_empty.as_ptr()), S_OK);
        assert_eq!(log.lock().unwrap().restarted, 1);
        assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), S_OK);
        assert_eq!(com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
        assert_eq!(met, ME_SESSION_STARTED);
        com_call_release(ev);

        assert_eq!(s_stop(sess), S_OK);
        assert_eq!(log.lock().unwrap().stopped, 1);
        assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), S_OK);
        assert_eq!(com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
        assert_eq!(met, ME_SESSION_STOPPED);
        com_call_release(ev);

        assert_eq!(s_clear(sess), S_OK);
        assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), S_OK);
        assert_eq!(com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
        assert_eq!(met, ME_SESSION_TOPOLOGIES_CLEARED);
        com_call_release(ev);

        assert_eq!(s_close(sess), S_OK);
        assert_eq!(log.lock().unwrap().shutdown, 1);
        assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), S_OK);
        assert_eq!(com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
        assert_eq!(met, ME_SESSION_CLOSED);
        com_call_release(ev);

        // Shutdown marks session shut down and rejects further operations with MF_E_SHUTDOWN.
        assert_eq!(s_shutdown(sess), S_OK);
        assert_eq!(s_get_ev(sess, MF_EVENT_FLAG_NO_WAIT, &mut ev), MF_E_SHUTDOWN);
        assert_eq!(s_set_topo(sess, 0, topo), MF_E_SHUTDOWN);
        assert_eq!(s_get_clk(sess, &mut clk), MF_E_SHUTDOWN);

        // Verify IMFShutdown on SampleGrabberSink works via IMFActivate::ShutdownObject.
        let mut sd_iface: *mut c_void = std::ptr::null_mut();
        assert_eq!(activate_obj(act, &IID_IMFShutdown, &mut sd_iface), S_OK);
        com_call_release(sd_iface);
        assert_eq!(com_call_slot(act, 34, 0, 0, 0), S_OK); // ShutdownObject

        com_call_release(sess);
        com_call_release(topo);
        com_call_release(out_node);
        com_call_release(act);
        com_call_release(cb);
        com_call_release(mt);
    }
}
