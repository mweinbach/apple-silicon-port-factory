//! Optional provenance for DSV recording failures. Snapshot source values at
//! the CPU call, then replay history alongside the matching command. No COM
//! or Metal resource is retained. Weak identities disambiguate address reuse.
//! History spans lists in *recording* order and is never proof of execution.
use super::resource;
pub(super) use d3d12_metal::metal::cmdlist::depth_trace_enabled as enabled;
use d3d12_metal::{
    metal::{descriptor::TARGET_DESCRIPTOR_SIZE, passtiming, resource::Resource},
    types::{resource_flags, ResourceBarrier},
};
use std::{
    collections::{BTreeMap, VecDeque},
    ffi::c_void,
    sync::{Arc, LazyLock, Mutex, Weak},
};

const STRIDE: usize = TARGET_DESCRIPTOR_SIZE as usize;
const HISTORY: usize = 2048;

#[derive(Default)]
struct State {
    slots: BTreeMap<usize, Arc<Source>>,
    recent: VecDeque<Event>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Default::default);

struct Source {
    resource: Weak<Resource>,
    description: String,
}

pub(super) fn forget(base: usize, count: usize) {
    let end = base.saturating_add(count.saturating_mul(STRIDE));
    let mut s = STATE.lock().unwrap();
    while let Some((&h, _)) = s.slots.range(base..end).next() {
        s.slots.remove(&h);
    }
}

pub(super) fn created(handle: usize, guest: usize, r: &resource::Resource, desc: Option<[u32; 6]>) {
    let raw = desc.map_or_else(
        || "default".into(),
        |d| {
            // Ignore padding and inactive union words in guest descriptors.
            let end = match d[1] {
                1 | 3 => 4,
                2 | 4 => 6,
                6 => 5,
                _ => 3,
            };
            format!("{:?}", &d[..end])
        },
    );
    let source = Source {
        resource: Arc::downgrade(&r.r),
        description: format!("created_handle={handle:#x} raw_dsv={raw} guest_resource={guest:#x} initial_state={:#x} resource_desc={:?}", r.initial_state, r.r.desc),
    };
    STATE.lock().unwrap().slots.insert(handle, Arc::new(source));
}

pub(super) fn copied(dst: usize, src: usize, count: usize) {
    let mut s = STATE.lock().unwrap();
    // Mirror the host copy even for overlapping ranges.
    let items: Vec<_> = (0..count)
        .map(|i| s.slots.get(&(src + i * STRIDE)).cloned())
        .collect();
    for (i, item) in items.into_iter().enumerate() {
        let h = dst + i * STRIDE;
        if let Some(source) = item {
            s.slots.insert(h, source);
        } else {
            s.slots.remove(&h);
        }
    }
}

// None is a wildcard alias endpoint. Only DSV-capable resources and
// wildcards enter this bounded journal.
pub(super) struct Event {
    resource: Option<Weak<Resource>>,
    label: String,
}

fn event(resource: Option<Weak<Resource>>, list: usize, detail: String) -> Event {
    Event {
        resource,
        label: format!(
            "list={list:#x} frame={} {detail}",
            passtiming::current_submit_frame()
        ),
    }
}

pub(super) fn record(events: impl IntoIterator<Item = Event>) {
    let mut s = STATE.lock().unwrap();
    for e in events {
        if s.recent.len() == HISTORY {
            s.recent.pop_front();
        }
        s.recent.push_back(e);
    }
}

fn target(r: &resource::Resource) -> Option<Weak<Resource>> {
    (r.r.desc.Flags & resource_flags::ALLOW_DEPTH_STENCIL != 0).then(|| Arc::downgrade(&r.r))
}

pub(super) unsafe fn barriers(list: usize, b: *const ResourceBarrier, n: usize) -> Vec<Event> {
    let mut events = Vec::new();
    let resolve = |p| resource::from_ptr(p as *mut c_void).and_then(target);
    for i in 0..n {
        let rb = std::ptr::read_unaligned(b.add(i));
        let [a, next, after] = rb.u;
        match rb.Type {
            0 => {
                if let Some(r) = resolve(a) {
                    events.push(event(
                        Some(r),
                        list,
                        format!(
                            "transition flags={:#x} sub={:#x} before={:#x} after={:#x}",
                            rb.Flags,
                            next as u32,
                            next >> 32,
                            after as u32
                        ),
                    ));
                }
            }
            1 if rb.Flags == 0 => {
                let pair = format!("alias before={a:#x} after={next:#x}");
                if a == 0 || next == 0 {
                    events.push(event(None, list, pair));
                } else {
                    for p in [a, next] {
                        if let Some(r) = resolve(p) {
                            events.push(event(Some(r), list, pair.clone()));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    events
}

pub(super) fn clear(list: usize, h: usize, detail: String) -> Option<Event> {
    let r = STATE.lock().unwrap().slots.get(&h)?.resource.clone();
    Some(event(
        Some(r),
        list,
        format!("clear handle={h:#x} {detail}"),
    ))
}

pub(super) fn discard(
    list: usize,
    r: &resource::Resource,
    region: Option<(u32, u32, u32)>,
) -> Option<Event> {
    Some(event(
        Some(target(r)?),
        list,
        format!("discard rects_first_count={region:?}"),
    ))
}

/// Capture descriptor provenance synchronously. The returned formatter runs
/// on the recording thread and consults only metadata if the CPU heap changed.
pub(super) fn binding(
    list: usize,
    handle: usize,
    resource: usize,
) -> Box<dyn Fn() -> String + Send> {
    let source = STATE
        .lock()
        .unwrap()
        .slots
        .get(&handle)
        .filter(|d| d.resource.as_ptr() as usize == resource)
        .cloned();
    Box::new(move || {
        let id = format!("list_handle={list:#x} bound_handle={handle:#x}");
        let Some(source) = &source else {
            return format!("{id} raw_dsv=unavailable");
        };
        let s = STATE.lock().unwrap();
        let current = match s.slots.get(&handle) {
            Some(d) if Arc::ptr_eq(d, source) => "unchanged".into(),
            Some(d) => format!("overwritten [{}]", d.description),
            None => "retired_or_cleared".into(),
        };
        let mut history: Vec<_> = s
            .recent
            .iter()
            .rev()
            .filter(|e| {
                e.resource
                    .as_ref()
                    .is_none_or(|r| r.ptr_eq(&source.resource))
            })
            .take(8)
            .map(|e| e.label.as_str())
            .collect();
        history.reverse();
        format!(
            "{id} {} cpu_slot_at_replay={current} recent_recorded={history:?}",
            source.description
        )
    })
}
