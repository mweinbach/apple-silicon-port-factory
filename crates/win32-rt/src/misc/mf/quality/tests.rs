use super::*;
use crate::com::{com_call_add_ref, com_call_release, qi_helper, IID_IUnknown};
use crate::misc::mf::{
    MFCreatePresentationClock, MFCreateStandardQualityManager, MFCreateTopology,
    MFCreateTopologyNode, tests::TestPlatform, MF_TOPOLOGY_TRANSFORM_NODE,
};
use crate::misc::mfplat::{MFCreateMediaEvent, MFCreateSample};
use crate::types::{E_NOTIMPL, S_FALSE};
use std::ptr::null_mut;

unsafe fn refs(object: &ComPtr) -> u32 {
    com_call_add_ref(object.as_ptr());
    com_call_release(object.as_ptr())
}

unsafe fn rate(sink: Object, value: f32) -> HRESULT {
    let method = sink
        .cast::<*const usize>()
        .read_unaligned()
        .add(7)
        .read_unaligned();
    // OnClockSetRate receives the rate in XMM2, including at a translated call site.
    crate::call_guest8_xmm(
        method,
        sink as u64,
        15,
        0,
        0,
        0,
        0,
        0,
        0,
        [0, 0, value.to_bits() as u128, 0],
    )
    .0 as HRESULT
}

#[test]
fn quality_manager_owns_clock_subscription_and_releases_each_topology() {
    let _platform = TestPlatform::start();
    unsafe {
        type Factory = unsafe extern "win64" fn(*mut Object) -> HRESULT;
        let factory: Factory = MFCreateStandardQualityManager;
        assert_eq!(
            crate::lookup("mf.dll", "MFCreateStandardQualityManager"),
            Some(factory as *const ())
        );
        assert_eq!(factory(null_mut()), E_POINTER);
        let mut bytes = [0xccu8; 9];
        let out = bytes.as_mut_ptr().add(1).cast::<Object>();
        assert_eq!(factory(out), S_OK);
        assert_eq!(bytes[0], 0xcc);
        let manager = ComPtr::from_raw(out.read_unaligned()).unwrap();
        let ptr = manager.as_ptr();
        assert_eq!(manager.query_interface(&IID_MANAGER).unwrap().as_ptr(), ptr);
        let sink = manager.query_interface(&IID_IMFClockStateSink).unwrap();
        assert_ne!(sink.as_ptr(), ptr);
        assert_eq!(sink.query_interface(&IID_IUnknown).unwrap().as_ptr(), ptr);
        assert_eq!(com_call_slot(sink.as_ptr(), 3, 12, 1000, 0), S_OK);
        assert_eq!(rate(sink.as_ptr(), -0.5), S_OK);
        assert_eq!(lock(ptr.cast()).rate, -0.5);
        assert_eq!(rate(sink.as_ptr(), f32::NAN), E_INVALIDARG);
        assert_eq!(lock(ptr.cast()).rate, -0.5);
        assert_eq!(com_call_slot(sink.as_ptr(), 5, 20, 0, 0), S_OK);
        assert!(!lock(ptr.cast()).running);
        assert_eq!(com_call_slot(sink.as_ptr(), 6, 30, 0, 0), S_OK);
        assert!(lock(ptr.cast()).running);
        assert_eq!(com_call_slot(sink.as_ptr(), 4, 40, 0, 0), S_OK);
        assert!(!lock(ptr.cast()).running);
        drop(sink);
        let graph = receive_com(|p| MFCreateTopology(p)).unwrap();
        let first = receive_com(|p| MFCreatePresentationClock(p)).unwrap();
        let second = receive_com(|p| MFCreatePresentationClock(p)).unwrap();
        assert_eq!(com_call_slot(ptr, 4, 0, 0, 0), E_POINTER);
        for graph_arg in [0, graph.as_ptr() as u64, 0, graph.as_ptr() as u64] {
            assert_eq!(com_call_slot(ptr, 3, graph_arg, 0, 0), S_OK);
            assert_eq!(refs(&graph), if graph_arg == 0 { 1 } else { 2 });
        }
        for clock in [&first, &first, &second] {
            assert_eq!(com_call_slot(ptr, 4, clock.as_ptr() as u64, 0, 0), S_OK);
            assert_eq!(refs(clock), 2);
            assert_eq!(refs(&manager), 2);
        }
        assert_eq!(refs(&first), 1);
        for _ in 0..2 {
            assert_eq!(com_call_slot(ptr, 8, 0, 0, 0), S_OK);
            for method in 3..=7 {
                assert_eq!(com_call_slot(ptr, method, 0, 0, 0), MF_E_SHUTDOWN);
            }
            for object in [&second, &graph, &manager] {
                assert_eq!(refs(object), 1);
            }
        }
    }
}

type History = Mutex<Vec<usize>>;
type Advice = *mut ComObj<History>;

unsafe extern "win64" fn advise_qi(this: Advice, iid: *const Guid, out: *mut Object) -> HRESULT {
    qi_helper(
        this,
        iid,
        out,
        &[guid("f3706f0d-8ea2-4886-8000-7155e9ec2eae")],
    )
}
unsafe extern "win64" fn unsupported(_this: Advice, _value: u64) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn notify(this: Advice, event: Object, flags: *mut u32) -> HRESULT {
    let mut history = ComObj::inner(this).lock().unwrap();
    history.push(event as usize);
    flags.write_unaligned(u32::from(history.len() == 1));
    S_OK
}
unsafe fn decoder() -> ComPtr {
    static TABLE: OnceLock<[usize; 9]> = OnceLock::new();
    let vtable = register_vtable_once(&TABLE, || {
        [
            advise_qi as *const () as usize,
            com_add_ref::<History> as *const () as usize,
            com_release::<History> as *const () as usize,
            unsupported as *const () as usize,
            unsupported as *const () as usize,
            unsupported as *const () as usize,
            unsupported as *const () as usize,
            unsupported as *const () as usize,
            notify as *const () as usize,
        ]
    });
    ComPtr::from_raw(ComObj::new(vtable, History::default()).cast()).unwrap()
}
unsafe fn node(graph: &ComPtr, kind: u32, object: &ComPtr) -> ComPtr {
    let node = receive_com(|p| MFCreateTopologyNode(kind, p)).unwrap();
    assert_eq!(
        com_call_slot(node.as_ptr(), 33, object.as_ptr() as u64, 0, 0),
        S_OK
    );
    assert_eq!(
        com_call_slot(graph.as_ptr(), 34, node.as_ptr() as u64, 0, 0),
        S_OK
    );
    node
}
unsafe fn event(extended: Guid, ticks: i64) -> ComPtr {
    let value = [20u64, ticks as u64, 0];
    receive_com(|p| MFCreateMediaEvent(311, &extended, S_OK, value.as_ptr().cast(), p)).unwrap()
}

#[test]
fn quality_feedback_routes_by_branch_and_resumes_when_samples_are_timely() {
    let _platform = TestPlatform::start();
    unsafe {
        let manager = receive_com(|p| MFCreateStandardQualityManager(p)).unwrap();
        let ptr = manager.as_ptr();
        let graph = receive_com(|p| MFCreateTopology(p)).unwrap();
        let selected = decoder();
        let unrelated = decoder();
        let upstream = node(&graph, MF_TOPOLOGY_TRANSFORM_NODE, &selected);
        let _other = node(&graph, MF_TOPOLOGY_TRANSFORM_NODE, &unrelated);
        let sender = receive_com(|p| MFCreateSample(p)).unwrap();
        let downstream = node(&graph, MF_TOPOLOGY_OUTPUT_NODE, &sender);
        assert_eq!(
            com_call_slot(upstream.as_ptr(), 40, 0, downstream.as_ptr() as u64, 0),
            S_OK
        );
        assert_eq!(com_call_slot(ptr, 3, graph.as_ptr() as u64, 0, 0), S_OK);
        assert_eq!(com_call_slot(ptr, 5, 0, 0, 0), E_POINTER);
        assert_eq!(com_call_slot(sender.as_ptr(), 36, 120000, 0, 0), S_OK);
        let key = upstream.as_usize();
        for method in [5, 6] {
            assert_eq!(
                com_call_slot(ptr, method, key as u64, 0, sender.as_ptr() as u64),
                S_OK
            );
        }
        assert!(lock(ptr.cast()).timing[&key].elapsed.is_some());
        let lag = event(feedback::SAMPLE_LAG, 55000);
        let early = event(feedback::SAMPLE_LAG, -100);
        let latency = event(feedback::LATENCY, 3100);
        assert_eq!(
            com_call_slot(ptr, 7, selected.as_ptr() as u64, latency.as_ptr() as u64, 0),
            S_OK
        );
        assert_eq!(lock(ptr.cast()).timing[&key].reported, Some(3100));
        for (e, expected) in [(&lag, S_OK), (&lag, S_FALSE), (&early, S_OK), (&lag, S_OK)] {
            assert_eq!(
                com_call_slot(ptr, 7, sender.as_ptr() as u64, e.as_ptr() as u64, 0),
                expected
            );
        }
        let history = |decoder: &ComPtr| {
            ComObj::inner(decoder.as_ptr() as Advice)
                .lock()
                .unwrap()
                .clone()
        };
        assert_eq!(
            history(&selected),
            vec![lag.as_usize(), early.as_usize(), lag.as_usize()]
        );
        assert!(history(&unrelated).is_empty());
        let bad = event(feedback::LATENCY, -1);
        assert_eq!(
            com_call_slot(ptr, 7, sender.as_ptr() as u64, bad.as_ptr() as u64, 0),
            E_INVALIDARG
        );
        assert_eq!(com_call_slot(ptr, 8, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(upstream.as_ptr(), 41, 0, 0, 0), S_OK);
    }
}
