//! Standard IMFQualityManager. Clock and topology lifetimes follow Wine 12.0-rc2
//! dlls/mf/quality.c (Copyright 2022 Nikolay Sivov for CodeWeavers,
//! LGPL-2.1-or-later). Quality feedback follows mfidl.h and MEQualityNotify.

mod feedback;

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::offset_of;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use crate::com::{
    com_add_ref, com_call_slot, com_release, guid, qi_from_table, register_vtable_once, ComObj,
    ComPtr, Guid,
};
use crate::misc::mfplat::{MFGetSystemTime, MF_E_INVALIDREQUEST, MF_E_SHUTDOWN};
use crate::types::{E_INVALIDARG, E_POINTER, HRESULT, S_OK};

use super::{check_hr, receive_com, IID_IMFClockStateSink, MF_TOPOLOGY_OUTPUT_NODE};

type Object = *mut c_void;
type Manager = *mut ComObj<Inner>;
const SINK_OFFSET: usize = offset_of!(ComObj<Inner>, inner) + offset_of!(Inner, sink);
const IID_MANAGER: Guid = guid("8d009d86-5b9f-4115-b1fc-9f80d52ab8ab");

#[repr(C)]
struct Inner {
    sink: *const usize,
    state: Mutex<State>,
}

#[derive(Default)]
struct Timing {
    // A transform may reorder frames. Infer latency only for a matching pair.
    pending: Option<(i32, i64, i64)>,
    elapsed: Option<i64>,
    reported: Option<i64>,
}

#[derive(Default)]
struct State {
    shutdown: bool,
    registering: bool,
    clock: Option<Arc<ComPtr>>,
    graph: Option<Arc<feedback::Graph>>,
    running: bool,
    rate: f32,
    timing: HashMap<usize, Timing>,
    // (event source, decoder) pairs awaiting a timely arrival at the sink.
    blocked: HashSet<(usize, usize)>,
    generation: u64,
}

impl State {
    fn reset(&mut self) {
        self.timing.clear();
        self.blocked.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    fn active(&self) -> Result<(), HRESULT> {
        if self.shutdown {
            Err(MF_E_SHUTDOWN)
        } else {
            Ok(())
        }
    }
}

unsafe fn lock<'a>(this: Manager) -> MutexGuard<'a, State> {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

unsafe extern "win64" fn query(this: Manager, iid: *const Guid, out: *mut Object) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    qi_from_table(
        this,
        iid,
        out,
        &[
            (IID_MANAGER, this.cast()),
            (IID_IMFClockStateSink, this.byte_add(SINK_OFFSET).cast()),
        ],
    )
}

unsafe extern "win64" fn topology(this: Manager, topology: Object) -> HRESULT {
    if lock(this).shutdown {
        return MF_E_SHUTDOWN;
    }
    let next = if topology.is_null() {
        None
    } else {
        match feedback::Graph::new(topology) {
            Ok(graph) => Some(Arc::new(graph)),
            Err(hr) => return hr,
        }
    };
    let old = {
        let mut state = lock(this);
        if state.shutdown {
            return MF_E_SHUTDOWN;
        }
        state.reset();
        std::mem::replace(&mut state.graph, next)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn clock(this: Manager, clock: Object) -> HRESULT {
    {
        let mut state = lock(this);
        if state.shutdown {
            return MF_E_SHUTDOWN;
        }
        if clock.is_null() {
            return E_POINTER;
        }
        if state.registering {
            return MF_E_INVALIDREQUEST;
        }
        if state.clock.as_ref().is_some_and(|c| c.as_ptr() == clock) {
            return S_OK;
        }
        state.registering = true;
    }
    // A clock may synchronously call our state sink during registration.
    let next = ComPtr::retain(clock).map(Arc::new);
    let sink = this.byte_add(SINK_OFFSET) as u64;
    let hr = com_call_slot(clock, 11, sink, 0, 0);
    let old = {
        let mut state = lock(this);
        if hr < 0 {
            state.registering = false;
            return hr;
        }
        if state.shutdown {
            state.registering = false;
            drop(state);
            com_call_slot(clock, 12, sink, 0, 0);
            return MF_E_SHUTDOWN;
        }
        state.reset();
        std::mem::replace(&mut state.clock, next)
    };
    let result = old
        .as_ref()
        .map_or(S_OK, |c| com_call_slot(c.as_ptr(), 12, sink, 0, 0));
    lock(this).registering = false;
    result
}

unsafe extern "win64" fn sample<const INPUT: bool>(
    this: Manager,
    node: Object,
    index: i32,
    sample: Object,
) -> HRESULT {
    let key = node as usize;
    let (generation, clock, rate) = {
        let state = lock(this);
        if state.shutdown {
            return MF_E_SHUTDOWN;
        }
        if node.is_null() || sample.is_null() {
            return E_POINTER;
        }
        if index < 0 {
            return E_INVALIDARG;
        }
        let Some(view) = state.graph.as_ref().and_then(|graph| graph.nodes.get(&key)) else {
            return MF_E_INVALIDREQUEST;
        };
        let recovering = INPUT
            && view.kind == MF_TOPOLOGY_OUTPUT_NODE
            && state.running
            && state.rate != 0.0
            && state.blocked.iter().any(|&(from, _)| from == key);
        (
            state.generation,
            if recovering {
                state.clock.clone()
            } else {
                None
            },
            state.rate,
        )
    };
    let now = MFGetSystemTime();
    let mut timestamp = 0i64;
    let has_time = com_call_slot(sample, 35, &mut timestamp as *mut i64 as u64, 0, 0) >= 0;
    let mut current = 0i64;
    let timely = has_time
        && clock.is_some_and(|c| {
            com_call_slot(c.as_ptr(), 10, &mut current as *mut i64 as u64, 0, 0) >= 0
                && if rate > 0.0 {
                    timestamp >= current
                } else {
                    timestamp <= current
                }
        });
    let mut state = lock(this);
    if state.shutdown {
        return MF_E_SHUTDOWN;
    }
    if state.generation != generation {
        return MF_E_INVALIDREQUEST;
    }
    if timely {
        state.blocked.retain(|&(from, _)| from != key);
    }
    let info = state.timing.entry(key).or_default();
    if INPUT {
        info.pending = has_time.then_some((index, timestamp, now));
    } else if let Some((input, start, received)) = info.pending.take() {
        if has_time && input == index && start == timestamp {
            info.elapsed = Some(now.saturating_sub(received).max(0));
        }
    }
    S_OK
}

unsafe extern "win64" fn quality(this: Manager, object: Object, event: Object) -> HRESULT {
    feedback::handle(this, object, event).unwrap_or_else(|hr| hr)
}

unsafe extern "win64" fn shutdown(this: Manager) -> HRESULT {
    let (clock, graph) = {
        let mut state = lock(this);
        state.shutdown = true;
        state.reset();
        (state.clock.take(), state.graph.take())
    };
    if let Some(clock) = clock {
        com_call_slot(clock.as_ptr(), 12, this.byte_add(SINK_OFFSET) as u64, 0, 0);
    }
    drop(graph);
    S_OK
}

unsafe fn parent(sink: Object) -> Manager {
    sink.wrapping_byte_sub(SINK_OFFSET).cast()
}

unsafe extern "win64" fn sink_query(sink: Object, iid: *const Guid, out: *mut Object) -> HRESULT {
    query(parent(sink), iid, out)
}
unsafe extern "win64" fn sink_add_ref(sink: Object) -> u32 {
    ComObj::add_ref(parent(sink))
}
unsafe extern "win64" fn sink_release(sink: Object) -> u32 {
    ComObj::release(parent(sink))
}

unsafe fn transition(sink: Object, running: bool, reset: bool) -> HRESULT {
    let mut state = lock(parent(sink));
    if state.shutdown {
        return MF_E_SHUTDOWN;
    }
    if reset {
        state.reset();
    }
    state.running = running;
    S_OK
}

unsafe extern "win64" fn start(sink: Object, _now: i64, _position: i64) -> HRESULT {
    transition(sink, true, true)
}
unsafe extern "win64" fn stop(sink: Object, _now: i64) -> HRESULT {
    transition(sink, false, true)
}
unsafe extern "win64" fn pause(sink: Object, _now: i64) -> HRESULT {
    transition(sink, false, false)
}
unsafe extern "win64" fn restart(sink: Object, _now: i64) -> HRESULT {
    transition(sink, true, false)
}
unsafe extern "win64" fn set_rate(sink: Object, _now: i64, rate: f32) -> HRESULT {
    let mut state = lock(parent(sink));
    if state.shutdown {
        return MF_E_SHUTDOWN;
    }
    if !rate.is_finite() {
        return E_INVALIDARG;
    }
    if rate != state.rate {
        state.reset();
        state.rate = rate;
    }
    S_OK
}
crate::win64_bridge!(fn set_rate(*mut c_void, i64, f32) -> HRESULT);

pub(super) unsafe fn create(out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    static MANAGER: OnceLock<[usize; 9]> = OnceLock::new();
    static SINK: OnceLock<[usize; 8]> = OnceLock::new();
    let table = register_vtable_once(&MANAGER, || {
        [
            query as *const () as usize,
            com_add_ref::<Inner> as *const () as usize,
            com_release::<Inner> as *const () as usize,
            topology as *const () as usize,
            clock as *const () as usize,
            sample::<true> as *const () as usize,
            sample::<false> as *const () as usize,
            quality as *const () as usize,
            shutdown as *const () as usize,
        ]
    });
    let sink = register_vtable_once(&SINK, || {
        [
            sink_query as *const () as usize,
            sink_add_ref as *const () as usize,
            sink_release as *const () as usize,
            start as *const () as usize,
            stop as *const () as usize,
            pause as *const () as usize,
            restart as *const () as usize,
            crate::bridge_entry!(set_rate) as usize,
        ]
    });
    let state = Mutex::new(State {
        rate: 1.0,
        ..State::default()
    });
    out.write_unaligned(ComObj::new(table, Inner { sink, state }).cast());
    S_OK
}

#[cfg(test)]
mod tests;
