//! Wine 12 dlls/wined3d/{query,cs}.c (LGPL-2.1-or-later).
//! Event and timestamp queries refer to this device's CPU command stream.
//! The tick source is the same fixed-frequency monotonic clock as guest QPC.
//! Pipeline and occlusion counts apply only to successfully executed work.
use super::*;
use crate::kernel32::time::{interrupt_time_100ns, QPC_FREQUENCY};
use std::sync::{
    atomic::{fence, Ordering},
    Arc,
};

enum Phase {
    Created,
    Building([u64; 11]),
    Signalled([u64; 11]),
}
pub(super) struct Query {
    pub device: usize,
    parent: Parent,
    kind: u32,
    phase: Phase,
}
impl Query {
    fn size(&self) -> u32 {
        match self.kind {
            8 => 4,
            11 => 16,
            20 => 88,
            _ => 8,
        }
    }
}

pub unsafe extern "win64" fn wined3d_query_create(
    device: usize,
    kind: u32,
    parent: usize,
    ops: usize,
    dst: usize,
) -> i32 {
    if !is::<Device>(device) || !output::<usize>(dst) {
        return INVALID;
    }
    // The CPU engine has no hardware timing, stream-output, driver cache
    // or memory-pressure query source. Do not report invented samples.
    if !matches!(kind, 8..=12 | 20) {
        return NOT_AVAILABLE;
    }
    let Some(parent) = Parent::new(parent, ops) else {
        return INVALID;
    };
    write(
        dst,
        create(Query {
            device,
            parent,
            kind,
            phase: Phase::Created,
        }),
    );
    S_OK
}
// names: wined3d_query_incref wined3d_query_decref
ref_pair!(Query, wined3d_query_incref, wined3d_query_decref);
pub unsafe extern "win64" fn wined3d_query_get_parent(q: usize) -> usize {
    access::<Query, _>(q, |v| v.parent.addr).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_query_get_type(q: usize) -> u32 {
    access::<Query, _>(q, |v| v.kind).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_query_get_data_size(q: usize) -> u32 {
    access::<Query, _>(q, |v| v.size()).unwrap_or(0)
}
fn issue(q: usize, flags: u32) -> i32 {
    access::<Query, _>(q, |v| {
        if !is::<Device>(v.device) || flags & !3 != 0 {
            return INVALID;
        }
        v.phase = if flags & 2 != 0 {
            Phase::Building([0; 11])
        } else {
            fence(Ordering::SeqCst);
            let mut data = match v.phase {
                Phase::Building(counts) => counts,
                _ => [0; 11],
            };
            data[0] = match v.kind {
                8 => 1,
                10 => interrupt_time_100ns(),
                11 | 12 => QPC_FREQUENCY as u64,
                _ => data[0],
            };
            Phase::Signalled(data)
        };
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_query_issue(q: usize, flags: u32) -> i32 {
    issue(q, flags)
}
pub unsafe extern "win64" fn wined3d_device_context_issue_query(ctx: usize, q: usize, flags: u32) {
    let Some((device, deferred)) = context(ctx) else {
        return;
    };
    if access::<Query, _>(q, |q| q.device) != Some(device) || flags & !3 != 0 {
        return;
    }
    if deferred {
        let Some(retained) = Owned::acquire::<Query>(q) else {
            return;
        };
        enqueue(ctx, Arc::new(move || issue(retained.key(), flags)));
    } else {
        issue(q, flags);
    }
}
pub unsafe extern "win64" fn wined3d_query_get_data(
    q: usize,
    data: usize,
    size: u32,
    _flags: u32,
) -> i32 {
    access::<Query, _>(q, |v| {
        let value = match v.phase {
            Phase::Created => return INVALID,
            Phase::Building(_) => return crate::types::S_FALSE,
            Phase::Signalled(value) => value,
        };
        // The high DWORD of the disjoint field and trailing padding are zero.
        let bytes = value.map(u64::to_le_bytes);
        let bytes = bytes.as_flattened();
        if data != 0 && !store(data, &bytes[..size.min(v.size()) as usize]) {
            return INVALID;
        }
        S_OK
    })
    .unwrap_or(INVALID)
}

#[derive(Default)]
pub(super) struct Statistics {
    pub vertices: u64,
    pub primitives: u64,
    pub vertex_invocations: u64,
    pub clip_input: u64,
    pub clip_output: u64,
    pub fragments: u64,
    pub visible: u64,
    pub compute: u64,
}
impl Statistics {
    pub fn publish(self, device: usize) {
        for key in instances::<Query>() {
            access::<Query, _>(key, |q| {
                if q.device != device {
                    return;
                }
                let Phase::Building(counts) = &mut q.phase else {
                    return;
                };
                let add = |a: &mut u64, b: u64| *a = a.wrapping_add(b);
                match q.kind {
                    9 => add(&mut counts[0], self.visible),
                    20 => {
                        add(&mut counts[0], self.vertices);
                        add(&mut counts[1], self.primitives);
                        add(&mut counts[2], self.vertex_invocations);
                        add(&mut counts[5], self.clip_input);
                        add(&mut counts[6], self.clip_output);
                        add(&mut counts[7], self.fragments);
                        add(&mut counts[10], self.compute);
                    }
                    _ => (),
                }
            });
        }
    }
}

pub(super) fn predicate_allows(pipeline: &Pipeline) -> bool {
    let handle = pipeline.bindings.handle(Slot::Predicate);
    handle==0 || access::<Query,_>(handle,|q| {
        matches!(q.phase,Phase::Signalled(counts) if q.kind==9 && (counts[0]!=0)!=(pipeline.pred_value!=0))
    }).unwrap_or(false)
}
