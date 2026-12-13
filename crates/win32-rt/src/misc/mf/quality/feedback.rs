//! MEQualityNotify carries signed 100 ns durations in a VT_I8 PROPVARIANT.
//! Route a renderer notification only to upstream transforms on that branch.
//! The topology snapshot and callback targets stay alive outside the lock.

use super::*;
use crate::com::{com_call_qi, IID_IUnknown};
use crate::misc::mf::{IID_IMFStreamSink, MF_TOPOLOGY_TRANSFORM_NODE};
use crate::misc::mfplat::format_helpers::MF_MEDIA_TYPE_VIDEO;
use crate::misc::ole32::PropVariantClear;
use crate::types::S_FALSE;
use std::collections::VecDeque;

const IID_ADVISE: Guid = guid("ec15e2e9-e36b-4f7c-8758-77d452ef4ce7");
const IID_ADVISE2: Guid = guid("f3706f0d-8ea2-4886-8000-7155e9ec2eae");
pub(super) const SAMPLE_LAG: Guid = guid("30d15206-ed2a-4760-be17-eb4a9f12295c");
pub(super) const LATENCY: Guid = guid("f6b44af8-604d-46fe-a95d-45479b10c9bc");
const ME_QUALITY_NOTIFY: u32 = 311;
const CANNOT_KEEP_UP: u32 = 1;

pub(super) struct Node {
    node: ComPtr,
    pub(super) kind: u32,
}

impl Node {
    unsafe fn object(&self) -> Result<ComPtr, HRESULT> {
        receive_com(|p| com_call_slot(self.node.as_ptr(), 34, p as u64, 0, 0))
    }

    unsafe fn inputs(&self, queue: &mut VecDeque<usize>) -> Result<(), HRESULT> {
        let mut count = 0u32;
        check_hr(com_call_slot(
            self.node.as_ptr(),
            38,
            &mut count as *mut u32 as u64,
            0,
            0,
        ))?;
        // Guard sparse or malformed port tables before invoking guest code in a loop.
        if count > u16::MAX as u32 {
            return Err(E_INVALIDARG);
        }
        for index in 0..count {
            let mut output = 0u32;
            if let Ok(upstream) = receive_com(|p| {
                com_call_slot(
                    self.node.as_ptr(),
                    42,
                    index as u64,
                    p as u64,
                    &mut output as *mut u32 as u64,
                )
            }) {
                queue.push_back(upstream.as_usize());
            }
        }
        Ok(())
    }
}

pub(super) struct Graph {
    _topology: ComPtr,
    pub(super) nodes: HashMap<usize, Node>,
}

impl Graph {
    pub(super) unsafe fn new(topology: Object) -> Result<Self, HRESULT> {
        let owned = ComPtr::retain(topology).ok_or(E_POINTER)?;
        let mut nodes = HashMap::new();
        let mut count = 0u16;
        check_hr(com_call_slot(
            topology,
            36,
            &mut count as *mut u16 as u64,
            0,
            0,
        ))?;
        for index in 0..count {
            let node = receive_com(|p| com_call_slot(topology, 37, index as u64, p as u64, 0))?;
            let mut kind = 0u32;
            check_hr(com_call_slot(
                node.as_ptr(),
                35,
                &mut kind as *mut u32 as u64,
                0,
                0,
            ))?;
            nodes.insert(node.as_usize(), Node { node, kind });
        }
        Ok(Self {
            _topology: owned,
            nodes,
        })
    }

    unsafe fn sender(&self, object: Object) -> Result<(usize, ComPtr), HRESULT> {
        let identity = receive_com(|p| com_call_qi(object, &IID_IUnknown, p))?;
        for (&key, node) in &self.nodes {
            if let Ok(target) = node.object() {
                if target
                    .query_interface(&IID_IUnknown)
                    .is_ok_and(|p| p.as_ptr() == identity.as_ptr())
                {
                    return Ok((key, target));
                }
            }
        }
        Err(E_INVALIDARG)
    }
}

unsafe fn read_event(event: Object) -> Result<(Guid, i64), HRESULT> {
    let mut kind = 0u32;
    check_hr(com_call_slot(event, 33, &mut kind as *mut u32 as u64, 0, 0))?;
    if kind != ME_QUALITY_NOTIFY {
        return Err(E_INVALIDARG);
    }
    let mut status = S_OK;
    check_hr(com_call_slot(
        event,
        35,
        &mut status as *mut HRESULT as u64,
        0,
        0,
    ))?;
    check_hr(status)?;
    let mut extension = Guid::ZERO;
    check_hr(com_call_slot(
        event,
        34,
        &mut extension as *mut Guid as u64,
        0,
        0,
    ))?;
    let mut value = [0u64; 3];
    check_hr(com_call_slot(event, 36, value.as_mut_ptr() as u64, 0, 0))?;
    let valid = value[0] as u16 == 20; // VT_I8
    let ticks = value[1] as i64;
    PropVariantClear(value.as_mut_ptr().cast());
    if !valid
        || (extension != SAMPLE_LAG && extension != LATENCY)
        || (extension == LATENCY && ticks < 0)
    {
        return Err(E_INVALIDARG);
    }
    Ok((extension, ticks))
}

unsafe fn video_sink(object: &ComPtr) -> bool {
    let Ok(sink) = object.query_interface(&IID_IMFStreamSink) else {
        return false;
    };
    let Ok(handler) = receive_com(|p| com_call_slot(sink.as_ptr(), 9, p as u64, 0, 0)) else {
        return false;
    };
    let mut major = Guid::ZERO;
    com_call_slot(handler.as_ptr(), 8, &mut major as *mut Guid as u64, 0, 0) >= 0
        && major == MF_MEDIA_TYPE_VIDEO
}

pub(super) unsafe fn handle(
    this: Manager,
    object: Object,
    event: Object,
) -> Result<HRESULT, HRESULT> {
    let (graph, generation) = {
        let state = lock(this);
        state.active()?;
        if object.is_null() || event.is_null() {
            return Err(E_POINTER);
        }
        (
            state.graph.clone().ok_or(MF_E_INVALIDREQUEST)?,
            state.generation,
        )
    };
    let (extension, ticks) = read_event(event)?;
    let (sender, target) = graph.sender(object)?;
    let snapshot = || {
        let state = lock(this);
        state.active()?;
        if state.generation != generation {
            return Err(MF_E_INVALIDREQUEST);
        }
        Ok(state)
    };
    {
        let mut state = snapshot()?;
        if extension == LATENCY {
            state.timing.entry(sender).or_default().reported = Some(ticks);
            return Ok(S_OK);
        }
        if ticks <= 0 {
            state.blocked.retain(|&(key, _)| key != sender);
        }
    }
    let mut queue = VecDeque::from([sender]);
    let mut visited = HashSet::new();
    let mut advised = false;
    let mut decoder_busy = false;
    let mut legacy = Vec::new();
    while let Some(key) = queue.pop_front() {
        if !visited.insert(key) {
            continue;
        }
        let Some(node) = graph.nodes.get(&key) else {
            continue;
        };
        if key != sender && node.kind == MF_TOPOLOGY_TRANSFORM_NODE {
            if let Ok(decoder) = node.object() {
                if let Ok(advice) = decoder.query_interface(&IID_ADVISE2) {
                    if snapshot()?.blocked.contains(&(sender, key)) {
                        decoder_busy = true;
                        continue;
                    }
                    let mut flags = 0u32;
                    check_hr(com_call_slot(
                        advice.as_ptr(),
                        8,
                        event as u64,
                        &mut flags as *mut u32 as u64,
                        0,
                    ))?;
                    advised = true;
                    if ticks > 0 && flags & CANNOT_KEEP_UP != 0 {
                        snapshot()?.blocked.insert((sender, key));
                        decoder_busy = true;
                    }
                    // V2 decoders adjust themselves. Never issue V1 calls to them.
                    continue;
                }
                if let Ok(advice) = decoder.query_interface(&IID_ADVISE) {
                    let timing = snapshot()?;
                    let latency = timing
                        .timing
                        .get(&key)
                        .and_then(|t| t.reported.or(t.elapsed));
                    legacy.push((advice, latency));
                    continue;
                }
            }
        }
        node.inputs(&mut queue)?;
    }
    if ticks > 0 && (decoder_busy || !legacy.is_empty() || !advised) && video_sink(&target) {
        // DropTime is an absolute interval. A transform can report latency
        // explicitly if its samples cannot be paired. Never drop audio.
        for (advice, latency) in legacy {
            let duration = latency.filter(|&v| v > 0).map_or(ticks, |v| v.min(ticks));
            if com_call_slot(advice.as_ptr(), 7, duration as u64, 0, 0) >= 0 {
                advised = true;
            }
        }
        if decoder_busy || !advised {
            if let Ok(renderer) = target.query_interface(&IID_ADVISE) {
                check_hr(com_call_slot(renderer.as_ptr(), 7, ticks as u64, 0, 0))?;
                advised = true;
            }
        }
    }
    Ok(if advised { S_OK } else { S_FALSE })
}
