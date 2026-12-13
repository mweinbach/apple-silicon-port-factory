//! `IMFCollection`, `IMFTopologyNode`, and `IMFTopology` COM implementations for `mf.dll`.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_release, com_call_slot, read_guid, register_vtable,
    warn_qi_failed_once, write_null_out, ComPtr, Guid, IID_IUnknown,
};
use crate::misc::mfplat::attributes::{fill_attr_slots, qi_attr_common, AttrHeader, AttrStore};
use crate::misc::mfplat::{
    IID_IMFCollection, MF_E_INVALIDINDEX, MF_E_INVALIDTYPE, MF_E_NOT_FOUND,
};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, S_OK};

use super::{
    IID_IMFTopology, IID_IMFTopologyNode, MF_TOPOLOGY_OUTPUT_NODE, MF_TOPOLOGY_SOURCESTREAM_NODE,
    MF_TOPOLOGY_TEE_NODE, MF_TOPOLOGY_TRANSFORM_NODE,
};

const MAX_STREAM_INDEX: usize = 1024;

static NEXT_TOPO_ID: AtomicU64 = AtomicU64::new(1);

fn alloc_topo_id() -> u64 {
    loop {
        let id = NEXT_TOPO_ID.fetch_add(1, Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}

// ============================================================================
// IMFCollection (slots 0..9)
// ============================================================================

// Collection semantics adapted from Wine 12.0-rc2 dlls/mfplat/main.c,
// Copyright 2014 Austin English, LGPL-2.1-or-later. An Arc pins each owned
// reference while a reader calls guest AddRef without holding the collection lock.
#[repr(C)]
struct CollectionObj {
    vtbl: *const usize,
    refs: AtomicU32,
    items: Mutex<CollectionItems>,
}

// InsertElementAt permits gaps. Store only occupied positions so a distant
// DWORD index neither allocates every intervening slot nor needs an arbitrary cap.
#[derive(Default)]
struct CollectionItems {
    count: u32,
    entries: Vec<(u32, Arc<ComPtr>)>,
}

impl CollectionItems {
    fn insert(&mut self, index: u32, item: Option<&Arc<ComPtr>>) -> HRESULT {
        let Some(count) = self.count.max(index).checked_add(1) else {
            return crate::types::E_OUTOFMEMORY;
        };
        if item.is_some() && self.entries.try_reserve(1).is_err() {
            return crate::types::E_OUTOFMEMORY;
        }
        let at = self.entries.partition_point(|(i, _)| *i < index);
        for (i, _) in &mut self.entries[at..] {
            *i += 1;
        }
        if let Some(item) = item {
            self.entries.insert(at, (index, Arc::clone(item)));
        }
        self.count = count;
        S_OK
    }

    fn remove(&mut self, index: u32) -> Option<Arc<ComPtr>> {
        let at = self.entries.partition_point(|(i, _)| *i < index);
        let removed = if self.entries.get(at).is_some_and(|(i, _)| *i == index) {
            Some(self.entries.remove(at).1)
        } else {
            None
        };
        for (i, _) in &mut self.entries[at..] {
            *i -= 1;
        }
        self.count -= 1;
        removed
    }
}

#[inline]
unsafe fn coll_ref<'a>(this: usize) -> Option<&'a CollectionObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const CollectionObj))
    }
}

unsafe extern "win64" fn coll_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(c) = coll_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IMFCollection {
        c.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("IMFCollection", &iid);
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn coll_add_ref(this: usize) -> u32 {
    let Some(c) = coll_ref(this) else {
        return 0;
    };
    c.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn coll_release(this: usize) -> u32 {
    let Some(c) = coll_ref(this) else {
        return 0;
    };
    let prev = c.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut CollectionObj));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "win64" fn coll_get_element_count(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(c) = coll_ref(this) else {
        return E_INVALIDARG;
    };
    let n = c.items.lock().unwrap_or_else(|e| e.into_inner()).count;
    std::ptr::write_unaligned(out, n);
    S_OK
}

unsafe extern "win64" fn coll_get_element(
    this: usize,
    idx: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(c) = coll_ref(this) else {
        return E_INVALIDARG;
    };
    let item = {
        let items = c.items.lock().unwrap_or_else(|e| e.into_inner());
        if idx >= items.count {
            return E_INVALIDARG;
        }
        items
            .entries
            .binary_search_by_key(&idx, |(i, _)| *i)
            .ok()
            .map(|pos| Arc::clone(&items.entries[pos].1))
    };
    let Some(item) = item else {
        write_null_out(out);
        return crate::misc::mfplat::E_UNEXPECTED;
    };
    com_call_add_ref(item.as_ptr());
    out.write_unaligned(item.as_ptr());
    S_OK
}

unsafe extern "win64" fn coll_add_element(this: usize, elem: *mut c_void) -> HRESULT {
    let Some(c) = coll_ref(this) else {
        return E_INVALIDARG;
    };
    let item = ComPtr::retain(elem).map(Arc::new);
    let mut items = c.items.lock().unwrap_or_else(|e| e.into_inner());
    let index = items.count;
    items.insert(index, item.as_ref())
}

unsafe extern "win64" fn coll_remove_element(
    this: usize,
    idx: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(c) = coll_ref(this) else {
        return E_INVALIDARG;
    };
    let removed = {
        let mut items = c.items.lock().unwrap_or_else(|e| e.into_inner());
        if idx >= items.count {
            return E_INVALIDARG;
        }
        items.remove(idx)
    };
    // Transfer the owned reference. A concurrent GetElement may still be
    // retaining its snapshot, in which case give the caller a separate ref.
    let ptr = removed.map_or(std::ptr::null_mut(), |item| {
        Arc::try_unwrap(item)
            .unwrap_or_else(|shared| (*shared).clone())
            .into_raw()
    });
    out.write_unaligned(ptr);
    S_OK
}

unsafe extern "win64" fn coll_insert_element_at(
    this: usize,
    idx: u32,
    elem: *mut c_void,
) -> HRESULT {
    let Some(c) = coll_ref(this) else {
        return E_INVALIDARG;
    };
    let item = ComPtr::retain(elem).map(Arc::new);
    let mut items = c.items.lock().unwrap_or_else(|e| e.into_inner());
    items.insert(idx, item.as_ref())
}

unsafe extern "win64" fn coll_remove_all(this: usize) -> HRESULT {
    let Some(c) = coll_ref(this) else {
        return E_INVALIDARG;
    };
    let drained = std::mem::take(&mut *c.items.lock().unwrap_or_else(|e| e.into_inner()));
    drop(drained);
    S_OK
}

fn collection_vtable() -> &'static [usize; 9] {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            coll_qi as *const () as usize,
            coll_add_ref as *const () as usize,
            coll_release as *const () as usize,
            coll_get_element_count as *const () as usize,
            coll_get_element as *const () as usize,
            coll_add_element as *const () as usize,
            coll_remove_element as *const () as usize,
            coll_insert_element_at as *const () as usize,
            coll_remove_all as *const () as usize,
        ])
    })
}

pub(super) unsafe fn create_collection(items: Vec<usize>) -> *mut c_void {
    let obj = Box::new(CollectionObj {
        vtbl: collection_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        items: Mutex::new(CollectionItems {
            count: items.len() as u32,
            entries: items
                .into_iter()
                .enumerate()
                .filter_map(|(i, p)| {
                    ComPtr::from_raw(p as *mut c_void).map(|item| (i as u32, Arc::new(item)))
                })
                .collect(),
        }),
    });
    Box::into_raw(obj) as *mut c_void
}

// ============================================================================
// IMFTopologyNode (inherits IMFAttributes, slots 33..49)
// ============================================================================

/// Global graph mutex guarding all `TopologyNodeObj` `inputs`/`outputs` edges so
/// bidirectional connect/disconnect/cycle-check/drop is deadlock-free and UAF-free.
fn topo_graph_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Clone, Copy)]
struct NodeEdge {
    /// Target node pointer: strong AddRef'd for `outputs`, non-owning back-pointer for `inputs`.
    node: usize,
    peer_index: u32,
}

struct NodeGraphEdges {
    inputs: Vec<Option<NodeEdge>>,
    outputs: Vec<Option<NodeEdge>>,
}

struct NodeMeta {
    topo_id: u64,
    object: usize, // AddRef'd IUnknown*
    input_pref_types: Vec<Option<usize>>,  // AddRef'd IMFMediaType*
    output_pref_types: Vec<Option<usize>>, // AddRef'd IMFMediaType*
}

#[repr(C)]
struct TopologyNodeObj {
    hdr: AttrHeader,
    node_type: u32,
    meta: Mutex<NodeMeta>,
    /// Only accessed while holding `topo_graph_lock()`.
    edges: std::cell::UnsafeCell<NodeGraphEdges>,
}

// Safety: `edges` is strictly guarded by `topo_graph_lock()`.
unsafe impl Sync for TopologyNodeObj {}

impl Drop for TopologyNodeObj {
    fn drop(&mut self) {
        // Disconnect all outgoing edges under `topo_graph_lock` BEFORE deallocation so no
        // downstream node's `inputs` back-pointer can ever dangle.
        let mut to_release: Vec<usize> = Vec::new();
        {
            let _g = topo_graph_lock().lock().unwrap_or_else(|e| e.into_inner());
            let self_addr = self as *const TopologyNodeObj as usize;
            let edges = unsafe { &mut *self.edges.get() };
            for slot in edges.outputs.iter_mut() {
                if let Some(edge) = slot.take() {
                    if let Some(down) = unsafe { our_topo_node_ref(edge.node) } {
                        let down_edges = unsafe { &mut *down.edges.get() };
                        if let Some(in_slot) = down_edges.inputs.get_mut(edge.peer_index as usize) {
                            if in_slot.is_some_and(|e| e.node == self_addr) {
                                *in_slot = None;
                            }
                        }
                    }
                    to_release.push(edge.node);
                }
            }
            edges.inputs.clear();
        }
        for p in to_release {
            if p != 0 {
                unsafe { com_call_release(p as *mut c_void) };
            }
        }
        let meta = self.meta.get_mut().unwrap_or_else(|e| e.into_inner());
        if meta.object != 0 {
            let obj = meta.object;
            meta.object = 0;
            unsafe { com_call_release(obj as *mut c_void) };
        }
        for p in meta
            .input_pref_types
            .drain(..)
            .chain(meta.output_pref_types.drain(..))
            .flatten()
        {
            if p != 0 {
                unsafe { com_call_release(p as *mut c_void) };
            }
        }
    }
}

#[inline]
unsafe fn topo_node_ref<'a>(this: usize) -> Option<&'a TopologyNodeObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const TopologyNodeObj))
    }
}

#[inline]
unsafe fn our_topo_node_ref<'a>(ptr: usize) -> Option<&'a TopologyNodeObj> {
    if ptr == 0 {
        return None;
    }
    let mut vt_bytes = [0u8; 8];
    if !crate::crash::safe_read(ptr as u64, &mut vt_bytes) {
        return None;
    }
    let vt = usize::from_ne_bytes(vt_bytes) as *const usize;
    if vt == topo_node_vtable().as_ptr() {
        Some(&*(ptr as *const TopologyNodeObj))
    } else {
        None
    }
}

/// Atomically retain a live `TopologyNodeObj` if `refs > 0`; returns `false` if already dying.
fn try_add_ref_node(node: &TopologyNodeObj) -> bool {
    node.hdr
        .refs
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |r| {
            if r > 0 { Some(r + 1) } else { None }
        })
        .is_ok()
}

/// Returns true if `target` is reachable from `start` via forward `outputs` edges.
/// Caller MUST hold `topo_graph_lock()`.
unsafe fn graph_is_reachable(start: usize, target: usize) -> bool {
    let mut stack = vec![start];
    let mut visited = HashSet::new();
    while let Some(cur) = stack.pop() {
        if cur == target {
            return true;
        }
        if !visited.insert(cur) {
            continue;
        }
        if let Some(node) = our_topo_node_ref(cur) {
            let edges = &*node.edges.get();
            for edge in edges.outputs.iter().flatten() {
                if edge.node != 0 {
                    stack.push(edge.node);
                }
            }
        }
    }
    false
}

/// Disconnect all incoming and outgoing edges of `node` (used by `IMFTopology::RemoveNode`).
unsafe fn disconnect_node_all_edges(node_ptr: usize) {
    let mut to_release: Vec<usize> = Vec::new();
    if let Some(node) = our_topo_node_ref(node_ptr) {
        let _g = topo_graph_lock().lock().unwrap_or_else(|e| e.into_inner());
        let edges = &mut *node.edges.get();
        // Disconnect outgoing edges.
        for slot in edges.outputs.iter_mut() {
            if let Some(edge) = slot.take() {
                if let Some(down) = our_topo_node_ref(edge.node) {
                    let down_edges = &mut *down.edges.get();
                    if let Some(in_slot) = down_edges.inputs.get_mut(edge.peer_index as usize) {
                        if in_slot.is_some_and(|e| e.node == node_ptr) {
                            *in_slot = None;
                        }
                    }
                }
                to_release.push(edge.node);
            }
        }
        // Disconnect incoming edges (from upstream nodes that hold strong refs to `node_ptr`).
        for slot in edges.inputs.iter_mut() {
            if let Some(edge) = slot.take() {
                if let Some(up) = our_topo_node_ref(edge.node) {
                    let up_edges = &mut *up.edges.get();
                    if let Some(out_slot) = up_edges.outputs.get_mut(edge.peer_index as usize) {
                        if out_slot.is_some_and(|e| e.node == node_ptr) {
                            *out_slot = None;
                            to_release.push(node_ptr);
                        }
                    }
                }
            }
        }
    }
    for p in to_release {
        if p != 0 {
            com_call_release(p as *mut c_void);
        }
    }
}

unsafe extern "win64" fn node_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_attr_common(this, riid, ppv, Some(IID_IMFTopologyNode))
}

unsafe extern "win64" fn node_set_object(this: usize, p_object: *mut c_void) -> HRESULT {
    let Some(n) = topo_node_ref(this) else {
        return E_INVALIDARG;
    };
    if !p_object.is_null() {
        com_call_add_ref(p_object);
    }
    let old = {
        let mut meta = n.meta.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut meta.object, p_object as usize)
    };
    if old != 0 {
        com_call_release(old as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn node_get_object(this: usize, pp_object: *mut *mut c_void) -> HRESULT {
    if pp_object.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_object);
    let Some(n) = topo_node_ref(this) else {
        return E_INVALIDARG;
    };
    let obj = {
        let meta = n.meta.lock().unwrap_or_else(|e| e.into_inner());
        if meta.object == 0 {
            return E_FAIL;
        }
        com_call_add_ref(meta.object as *mut c_void);
        meta.object
    };
    std::ptr::write_unaligned(pp_object, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn node_get_type(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(n) = topo_node_ref(this) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out, n.node_type);
    S_OK
}

unsafe extern "win64" fn node_get_topo_id(this: usize, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(n) = topo_node_ref(this) else {
        return E_INVALIDARG;
    };
    let id = n.meta.lock().unwrap_or_else(|e| e.into_inner()).topo_id;
    std::ptr::write_unaligned(out, id);
    S_OK
}

unsafe extern "win64" fn node_set_topo_id(this: usize, id: u64) -> HRESULT {
    let Some(n) = topo_node_ref(this) else {
        return E_INVALIDARG;
    };
    n.meta.lock().unwrap_or_else(|e| e.into_inner()).topo_id = id;
    S_OK
}

unsafe extern "win64" fn node_get_input_count(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(n) = topo_node_ref(this) else {
        return E_INVALIDARG;
    };
    let _g = topo_graph_lock().lock().unwrap_or_else(|e| e.into_inner());
    let len = (&*n.edges.get()).inputs.len() as u32;
    std::ptr::write_unaligned(out, len);
    S_OK
}

unsafe extern "win64" fn node_get_output_count(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(n) = topo_node_ref(this) else {
        return E_INVALIDARG;
    };
    let _g = topo_graph_lock().lock().unwrap_or_else(|e| e.into_inner());
    let len = (&*n.edges.get()).outputs.len() as u32;
    std::ptr::write_unaligned(out, len);
    S_OK
}

unsafe extern "win64" fn node_connect_output(
    this: usize,
    out_idx: u32,
    downstream: *mut c_void,
    in_idx: u32,
) -> HRESULT {
    if downstream.is_null() {
        return E_POINTER;
    }
    let Some(up) = topo_node_ref(this) else {
        return E_INVALIDARG;
    };
    let down_addr = downstream as usize;
    if down_addr == this {
        return E_INVALIDARG;
    }
    let (oi, ii) = (out_idx as usize, in_idx as usize);
    if oi >= MAX_STREAM_INDEX || ii >= MAX_STREAM_INDEX {
        return E_INVALIDARG;
    }
    if up.node_type == MF_TOPOLOGY_OUTPUT_NODE {
        return MF_E_INVALIDTYPE;
    }
    // Check downstream node type via IMFTopologyNode::GetNodeType (slot 35).
    let mut down_type = 0u32;
    let hr = com_call_slot(downstream, 35, (&mut down_type as *mut u32) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    if down_type == MF_TOPOLOGY_SOURCESTREAM_NODE {
        return MF_E_INVALIDTYPE;
    }

    let mut to_release: Vec<usize> = Vec::new();
    {
        let _g = topo_graph_lock().lock().unwrap_or_else(|e| e.into_inner());
        // Reject cycles (`downstream` already reaches `this`).
        if graph_is_reachable(down_addr, this) {
            return E_INVALIDARG;
        }
        // Clear any existing outgoing edge on `(this, oi)`.
        let up_edges = &mut *up.edges.get();
        if up_edges.outputs.len() <= oi {
            up_edges.outputs.resize(oi + 1, None);
        }
        if let Some(old_out) = up_edges.outputs[oi].take() {
            if let Some(old_down) = our_topo_node_ref(old_out.node) {
                let ode = &mut *old_down.edges.get();
                if let Some(slot) = ode.inputs.get_mut(old_out.peer_index as usize) {
                    if slot.is_some_and(|e| e.node == this) {
                        *slot = None;
                    }
                }
            }
            to_release.push(old_out.node);
        }
        // Clear any existing incoming edge on `(downstream, ii)`.
        if let Some(down) = our_topo_node_ref(down_addr) {
            let down_edges = &mut *down.edges.get();
            if down_edges.inputs.len() <= ii {
                down_edges.inputs.resize(ii + 1, None);
            }
            if let Some(old_in) = down_edges.inputs[ii].take() {
                if let Some(old_up) = our_topo_node_ref(old_in.node) {
                    let oue = &mut *old_up.edges.get();
                    if let Some(slot) = oue.outputs.get_mut(old_in.peer_index as usize) {
                        if slot.is_some_and(|e| e.node == down_addr) {
                            *slot = None;
                            to_release.push(down_addr);
                        }
                    }
                }
            }
            down_edges.inputs[ii] = Some(NodeEdge {
                node: this,
                peer_index: out_idx,
            });
        }
        com_call_add_ref(downstream);
        up_edges.outputs[oi] = Some(NodeEdge {
            node: down_addr,
            peer_index: in_idx,
        });
    }
    for p in to_release {
        if p != 0 {
            com_call_release(p as *mut c_void);
        }
    }
    S_OK
}

unsafe extern "win64" fn node_disconnect_output(this: usize, out_idx: u32) -> HRESULT {
    let Some(up) = topo_node_ref(this) else {
        return E_INVALIDARG;
    };
    let oi = out_idx as usize;
    let released = {
        let _g = topo_graph_lock().lock().unwrap_or_else(|e| e.into_inner());
        let up_edges = &mut *up.edges.get();
        let Some(slot) = up_edges.outputs.get_mut(oi) else {
            return MF_E_NOT_FOUND;
        };
        let Some(old) = slot.take() else {
            return MF_E_NOT_FOUND;
        };
        if let Some(down) = our_topo_node_ref(old.node) {
            let down_edges = &mut *down.edges.get();
            if let Some(in_slot) = down_edges.inputs.get_mut(old.peer_index as usize) {
                if in_slot.is_some_and(|e| e.node == this) {
                    *in_slot = None;
                }
            }
        }
        old.node
    };
    if released != 0 {
        com_call_release(released as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn node_get_input(
    this: usize,
    in_idx: u32,
    pp_upstream: *mut *mut c_void,
    pdw_out_idx: *mut u32,
) -> HRESULT {
    if pp_upstream.is_null() || pdw_out_idx.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_upstream);
    std::ptr::write_unaligned(pdw_out_idx, 0);
    let Some(down) = topo_node_ref(this) else {
        return E_INVALIDARG;
    };
    let found = {
        let _g = topo_graph_lock().lock().unwrap_or_else(|e| e.into_inner());
        let down_edges = &*down.edges.get();
        match down_edges.inputs.get(in_idx as usize).and_then(|e| *e) {
            Some(edge) => {
                if let Some(up) = our_topo_node_ref(edge.node) {
                    if try_add_ref_node(up) {
                        Some((edge.node, edge.peer_index))
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            None => None,
        }
    };
    let Some((up_ptr, up_idx)) = found else {
        return MF_E_NOT_FOUND;
    };
    std::ptr::write_unaligned(pp_upstream, up_ptr as *mut c_void);
    std::ptr::write_unaligned(pdw_out_idx, up_idx);
    S_OK
}

unsafe extern "win64" fn node_get_output(
    this: usize,
    out_idx: u32,
    pp_downstream: *mut *mut c_void,
    pdw_in_idx: *mut u32,
) -> HRESULT {
    if pp_downstream.is_null() || pdw_in_idx.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_downstream);
    std::ptr::write_unaligned(pdw_in_idx, 0);
    let Some(up) = topo_node_ref(this) else {
        return E_INVALIDARG;
    };
    let found = {
        let _g = topo_graph_lock().lock().unwrap_or_else(|e| e.into_inner());
        let up_edges = &*up.edges.get();
        match up_edges.outputs.get(out_idx as usize).and_then(|e| *e) {
            Some(edge) if edge.node != 0 => {
                com_call_add_ref(edge.node as *mut c_void);
                Some((edge.node, edge.peer_index))
            }
            _ => None,
        }
    };
    let Some((down_ptr, down_idx)) = found else {
        return MF_E_NOT_FOUND;
    };
    std::ptr::write_unaligned(pp_downstream, down_ptr as *mut c_void);
    std::ptr::write_unaligned(pdw_in_idx, down_idx);
    S_OK
}

unsafe fn set_pref_type(vec: &mut Vec<Option<usize>>, idx: usize, mt: *mut c_void) -> Option<usize> {
    if vec.len() <= idx {
        vec.resize(idx + 1, None);
    }
    let val = if mt.is_null() { None } else { Some(mt as usize) };
    std::mem::replace(&mut vec[idx], val)
}

unsafe extern "win64" fn node_set_output_pref_type(
    this: usize,
    out_idx: u32,
    p_type: *mut c_void,
) -> HRESULT {
    let Some(n) = topo_node_ref(this) else {
        return E_INVALIDARG;
    };
    let idx = out_idx as usize;
    if idx >= MAX_STREAM_INDEX {
        return E_INVALIDARG;
    }
    if !p_type.is_null() {
        com_call_add_ref(p_type);
    }
    let old = {
        let mut meta = n.meta.lock().unwrap_or_else(|e| e.into_inner());
        set_pref_type(&mut meta.output_pref_types, idx, p_type)
    };
    if let Some(prev) = old {
        if prev != 0 {
            com_call_release(prev as *mut c_void);
        }
    }
    S_OK
}

unsafe extern "win64" fn node_get_output_pref_type(
    this: usize,
    out_idx: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(n) = topo_node_ref(this) else {
        return E_INVALIDARG;
    };
    let mt = {
        let meta = n.meta.lock().unwrap_or_else(|e| e.into_inner());
        match meta.output_pref_types.get(out_idx as usize).and_then(|x| *x) {
            Some(p) if p != 0 => {
                com_call_add_ref(p as *mut c_void);
                p
            }
            _ => return MF_E_NOT_FOUND,
        }
    };
    std::ptr::write_unaligned(pp_type, mt as *mut c_void);
    S_OK
}

unsafe extern "win64" fn node_set_input_pref_type(
    this: usize,
    in_idx: u32,
    p_type: *mut c_void,
) -> HRESULT {
    let Some(n) = topo_node_ref(this) else {
        return E_INVALIDARG;
    };
    let idx = in_idx as usize;
    if idx >= MAX_STREAM_INDEX {
        return E_INVALIDARG;
    }
    if !p_type.is_null() {
        com_call_add_ref(p_type);
    }
    let old = {
        let mut meta = n.meta.lock().unwrap_or_else(|e| e.into_inner());
        set_pref_type(&mut meta.input_pref_types, idx, p_type)
    };
    if let Some(prev) = old {
        if prev != 0 {
            com_call_release(prev as *mut c_void);
        }
    }
    S_OK
}

unsafe extern "win64" fn node_get_input_pref_type(
    this: usize,
    in_idx: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(n) = topo_node_ref(this) else {
        return E_INVALIDARG;
    };
    let mt = {
        let meta = n.meta.lock().unwrap_or_else(|e| e.into_inner());
        match meta.input_pref_types.get(in_idx as usize).and_then(|x| *x) {
            Some(p) if p != 0 => {
                com_call_add_ref(p as *mut c_void);
                p
            }
            _ => return MF_E_NOT_FOUND,
        }
    };
    std::ptr::write_unaligned(pp_type, mt as *mut c_void);
    S_OK
}

unsafe extern "win64" fn node_clone_from(this: usize, p_node: *mut c_void) -> HRESULT {
    if p_node.is_null() {
        return E_POINTER;
    }
    if p_node as usize == this {
        return S_OK;
    }
    let Some(dst) = topo_node_ref(this) else {
        return E_INVALIDARG;
    };
    let mut src_type = 0u32;
    let hr = com_call_slot(p_node, 35, (&mut src_type as *mut u32) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    if src_type != dst.node_type {
        return MF_E_INVALIDTYPE;
    }

    // Copy TOPOID (GetTopoNodeID is slot 36).
    let mut src_id = 0u64;
    let id_hr = com_call_slot(p_node, 36, (&mut src_id as *mut u64) as u64, 0, 0);
    if id_hr < 0 {
        return id_hr;
    }

    // Copy IMFAttributes (CopyAllItems is slot 32).
    let chr = com_call_slot(p_node, 32, this as u64, 0, 0);
    if chr < 0 {
        return chr;
    }

    let _ = node_set_topo_id(this, src_id);

    // Copy underlying object if set.
    let mut src_obj: *mut c_void = std::ptr::null_mut();
    if com_call_slot(p_node, 34, (&mut src_obj as *mut *mut c_void) as u64, 0, 0) >= 0 {
        let _ = node_set_object(this, src_obj);
        com_call_release(src_obj);
    } else {
        let _ = node_set_object(this, std::ptr::null_mut());
    }

    // Copy preferred media types when source is one of our nodes (or via GetInput/OutputCount).
    if let Some(src) = our_topo_node_ref(p_node as usize) {
        let (in_pref, out_pref) = {
            let sm = src.meta.lock().unwrap_or_else(|e| e.into_inner());
            let mut ins = Vec::with_capacity(sm.input_pref_types.len());
            for opt in &sm.input_pref_types {
                if let Some(p) = *opt {
                    if p != 0 {
                        com_call_add_ref(p as *mut c_void);
                    }
                }
                ins.push(*opt);
            }
            let mut outs = Vec::with_capacity(sm.output_pref_types.len());
            for opt in &sm.output_pref_types {
                if let Some(p) = *opt {
                    if p != 0 {
                        com_call_add_ref(p as *mut c_void);
                    }
                }
                outs.push(*opt);
            }
            (ins, outs)
        };
        let (old_in, old_out) = {
            let mut dm = dst.meta.lock().unwrap_or_else(|e| e.into_inner());
            (
                std::mem::replace(&mut dm.input_pref_types, in_pref),
                std::mem::replace(&mut dm.output_pref_types, out_pref),
            )
        };
        for p in old_in.into_iter().chain(old_out).flatten() {
            if p != 0 {
                com_call_release(p as *mut c_void);
            }
        }
    }
    S_OK
}

fn topo_node_vtable() -> &'static [usize; 49] {
    static VTBL: OnceLock<[usize; 49]> = OnceLock::new();
    VTBL.get_or_init(|| {
        let base = fill_attr_slots::<TopologyNodeObj>(node_qi as *const () as usize);
        let mut full = [0usize; 49];
        full[..33].copy_from_slice(&base);
        full[33] = node_set_object as *const () as usize;
        full[34] = node_get_object as *const () as usize;
        full[35] = node_get_type as *const () as usize;
        full[36] = node_get_topo_id as *const () as usize;
        full[37] = node_set_topo_id as *const () as usize;
        full[38] = node_get_input_count as *const () as usize;
        full[39] = node_get_output_count as *const () as usize;
        full[40] = node_connect_output as *const () as usize;
        full[41] = node_disconnect_output as *const () as usize;
        full[42] = node_get_input as *const () as usize;
        full[43] = node_get_output as *const () as usize;
        full[44] = node_set_output_pref_type as *const () as usize;
        full[45] = node_get_output_pref_type as *const () as usize;
        full[46] = node_set_input_pref_type as *const () as usize;
        full[47] = node_get_input_pref_type as *const () as usize;
        full[48] = node_clone_from as *const () as usize;
        register_vtable(full)
    })
}

pub(super) unsafe fn create_topology_node(
    node_type: u32,
    pp_node: *mut *mut c_void,
) -> HRESULT {
    if pp_node.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_node);
    if !matches!(
        node_type,
        MF_TOPOLOGY_OUTPUT_NODE
            | MF_TOPOLOGY_SOURCESTREAM_NODE
            | MF_TOPOLOGY_TRANSFORM_NODE
            | MF_TOPOLOGY_TEE_NODE
    ) {
        return E_INVALIDARG;
    }
    let obj = Box::new(TopologyNodeObj {
        hdr: AttrHeader {
            vtbl: topo_node_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(8),
        },
        node_type,
        meta: Mutex::new(NodeMeta {
            topo_id: alloc_topo_id(),
            object: 0,
            input_pref_types: Vec::new(),
            output_pref_types: Vec::new(),
        }),
        edges: std::cell::UnsafeCell::new(NodeGraphEdges {
            inputs: Vec::new(),
            outputs: Vec::new(),
        }),
    });
    std::ptr::write_unaligned(pp_node, Box::into_raw(obj) as *mut c_void);
    S_OK
}

// ============================================================================
// IMFTopology (inherits IMFAttributes, slots 33..43)
// ============================================================================

#[repr(C)]
struct TopologyObj {
    hdr: AttrHeader,
    topo_id: u64,
    nodes: Mutex<Vec<usize>>, // AddRef'd IMFTopologyNode*
}

impl Drop for TopologyObj {
    fn drop(&mut self) {
        let nodes = self.nodes.get_mut().unwrap_or_else(|e| e.into_inner());
        for p in nodes.drain(..) {
            if p != 0 {
                unsafe { com_call_release(p as *mut c_void) };
            }
        }
    }
}

#[inline]
unsafe fn topo_ref<'a>(this: usize) -> Option<&'a TopologyObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const TopologyObj))
    }
}

unsafe extern "win64" fn topo_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_attr_common(this, riid, ppv, Some(IID_IMFTopology))
}

unsafe extern "win64" fn topo_get_id(this: usize, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(t) = topo_ref(this) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out, t.topo_id);
    S_OK
}

unsafe extern "win64" fn topo_add_node(this: usize, p_node: *mut c_void) -> HRESULT {
    if p_node.is_null() {
        return E_POINTER;
    }
    let Some(t) = topo_ref(this) else {
        return E_INVALIDARG;
    };
    let mut new_id = 0u64;
    let hr = com_call_slot(p_node, 36, (&mut new_id as *mut u64) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }

    // Check duplicate pointer / TOPOID atomically against concurrent AddNode calls by retrying
    // only if `nodes.len()` changed while we called external GetTopoNodeID outside the lock.
    loop {
        let (existing, snap_len) = {
            let nodes = t.nodes.lock().unwrap_or_else(|e| e.into_inner());
            if nodes.len() >= u16::MAX as usize || nodes.contains(&(p_node as usize)) {
                return E_INVALIDARG;
            }
            for &n in nodes.iter() {
                com_call_add_ref(n as *mut c_void);
            }
            (nodes.clone(), nodes.len())
        };
        let mut dup_id = false;
        for n in existing {
            let mut id = 0u64;
            if com_call_slot(n as *mut c_void, 36, (&mut id as *mut u64) as u64, 0, 0) >= 0
                && id == new_id
            {
                dup_id = true;
            }
            com_call_release(n as *mut c_void);
        }
        if dup_id {
            return E_INVALIDARG;
        }

        let mut nodes = t.nodes.lock().unwrap_or_else(|e| e.into_inner());
        if nodes.len() >= u16::MAX as usize || nodes.contains(&(p_node as usize)) {
            return E_INVALIDARG;
        }
        if nodes.len() != snap_len {
            continue;
        }
        com_call_add_ref(p_node);
        nodes.push(p_node as usize);
        return S_OK;
    }
}

unsafe extern "win64" fn topo_remove_node(this: usize, p_node: *mut c_void) -> HRESULT {
    if p_node.is_null() {
        return E_POINTER;
    }
    let Some(t) = topo_ref(this) else {
        return E_INVALIDARG;
    };
    let removed = {
        let mut nodes = t.nodes.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = nodes.iter().position(|&p| p == p_node as usize) {
            Some(nodes.remove(pos))
        } else {
            None
        }
    };
    let Some(ptr) = removed else {
        return E_INVALIDARG;
    };
    disconnect_node_all_edges(ptr);
    com_call_release(ptr as *mut c_void);
    S_OK
}

/// `HRESULT IMFTopology::GetNodeCount(WORD *pwNodes)` (`u16` per `mfidl.h`).
unsafe extern "win64" fn topo_get_node_count(this: usize, out: *mut u16) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(t) = topo_ref(this) else {
        return E_INVALIDARG;
    };
    let count = t.nodes.lock().unwrap_or_else(|e| e.into_inner()).len().min(u16::MAX as usize) as u16;
    std::ptr::write_unaligned(out, count);
    S_OK
}

/// `HRESULT IMFTopology::GetNode(WORD wIndex, IMFTopologyNode **ppNode)`.
unsafe extern "win64" fn topo_get_node(
    this: usize,
    index: u16,
    pp_node: *mut *mut c_void,
) -> HRESULT {
    if pp_node.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_node);
    let Some(t) = topo_ref(this) else {
        return E_INVALIDARG;
    };
    let node = {
        let nodes = t.nodes.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&p) = nodes.get(index as usize) else {
            return MF_E_INVALIDINDEX;
        };
        com_call_add_ref(p as *mut c_void);
        p
    };
    std::ptr::write_unaligned(pp_node, node as *mut c_void);
    S_OK
}

unsafe extern "win64" fn topo_clear(this: usize) -> HRESULT {
    let Some(t) = topo_ref(this) else {
        return E_INVALIDARG;
    };
    let drained: Vec<usize> = t
        .nodes
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain(..)
        .collect();
    for p in drained {
        if p != 0 {
            disconnect_node_all_edges(p);
            com_call_release(p as *mut c_void);
        }
    }
    S_OK
}

unsafe extern "win64" fn topo_clone_from(this: usize, p_topology: *mut c_void) -> HRESULT {
    if p_topology.is_null() {
        return E_POINTER;
    }
    if p_topology as usize == this {
        return S_OK;
    }
    if topo_ref(this).is_none() {
        return E_INVALIDARG;
    }

    // Clear existing nodes and copy IMFAttributes (slot 32).
    let _ = topo_clear(this);
    let chr = com_call_slot(p_topology, 32, this as u64, 0, 0);
    if chr < 0 {
        return chr;
    }

    // Enumerate source nodes via GetNodeCount (slot 36) / GetNode (slot 37).
    let mut src_count = 0u16;
    let hr = com_call_slot(p_topology, 36, (&mut src_count as *mut u16) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }

    let mut src_nodes: Vec<*mut c_void> = Vec::with_capacity(src_count as usize);
    let mut cloned_nodes: Vec<*mut c_void> = Vec::with_capacity(src_count as usize);
    let mut ptr_map: HashMap<usize, *mut c_void> = HashMap::with_capacity(src_count as usize);
    for i in 0..src_count {
        let mut snode: *mut c_void = std::ptr::null_mut();
        if com_call_slot(p_topology, 37, i as u64, (&mut snode as *mut *mut c_void) as u64, 0) < 0
            || snode.is_null()
        {
            continue;
        }
        let mut ntype = 0u32;
        if com_call_slot(snode, 35, (&mut ntype as *mut u32) as u64, 0, 0) < 0 {
            com_call_release(snode);
            continue;
        }
        let mut cloned: *mut c_void = std::ptr::null_mut();
        if create_topology_node(ntype, &mut cloned) < 0 {
            com_call_release(snode);
            continue;
        }
        // CloneFrom (slot 48) copies attributes, TOPOID, object, and preferred media types.
        let _ = com_call_slot(cloned, 48, snode as u64, 0, 0);
        if topo_add_node(this, cloned) >= 0 {
            ptr_map.insert(snode as usize, cloned);
            src_nodes.push(snode);
            // Retain our local ref on `cloned` until edge reconstruction finishes.
            cloned_nodes.push(cloned);
        } else {
            com_call_release(snode);
            com_call_release(cloned);
        }
    }

    // Reconstruct edges between cloned nodes.
    for snode in &src_nodes {
        let Some(&cloned_up) = ptr_map.get(&(*snode as usize)) else {
            continue;
        };
        let mut out_cnt = 0u32;
        if com_call_slot(*snode, 39, (&mut out_cnt as *mut u32) as u64, 0, 0) < 0 {
            continue;
        }
        for oi in 0..out_cnt {
            let mut down: *mut c_void = std::ptr::null_mut();
            let mut ii = 0u32;
            if com_call_slot(
                *snode,
                43,
                oi as u64,
                (&mut down as *mut *mut c_void) as u64,
                (&mut ii as *mut u32) as u64,
            ) >= 0
                && !down.is_null()
            {
                if let Some(&cloned_down) = ptr_map.get(&(down as usize)) {
                    let _ = com_call_slot(cloned_up, 40, oi as u64, cloned_down as u64, ii as u64);
                }
                com_call_release(down);
            }
        }
    }
    for snode in src_nodes {
        com_call_release(snode);
    }
    for cnode in cloned_nodes {
        com_call_release(cnode);
    }
    S_OK
}

unsafe extern "win64" fn topo_get_node_by_id(
    this: usize,
    qw_id: u64,
    pp_node: *mut *mut c_void,
) -> HRESULT {
    if pp_node.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_node);
    let Some(t) = topo_ref(this) else {
        return E_INVALIDARG;
    };
    let snapshot: Vec<usize> = {
        let nodes = t.nodes.lock().unwrap_or_else(|e| e.into_inner());
        for &p in nodes.iter() {
            com_call_add_ref(p as *mut c_void);
        }
        nodes.clone()
    };
    let mut found: *mut c_void = std::ptr::null_mut();
    for p in snapshot {
        if found.is_null() {
            let mut id = 0u64;
            if com_call_slot(p as *mut c_void, 36, (&mut id as *mut u64) as u64, 0, 0) >= 0
                && id == qw_id
            {
                found = p as *mut c_void;
                continue; // transfer this ref to caller
            }
        }
        com_call_release(p as *mut c_void);
    }
    if found.is_null() {
        MF_E_NOT_FOUND
    } else {
        std::ptr::write_unaligned(pp_node, found);
        S_OK
    }
}

unsafe fn topo_filter_collection(
    this: usize,
    want_type: u32,
    pp_coll: *mut *mut c_void,
) -> HRESULT {
    if pp_coll.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_coll);
    let Some(t) = topo_ref(this) else {
        return E_INVALIDARG;
    };
    let snapshot: Vec<usize> = {
        let nodes = t.nodes.lock().unwrap_or_else(|e| e.into_inner());
        for &p in nodes.iter() {
            com_call_add_ref(p as *mut c_void);
        }
        nodes.clone()
    };
    let mut matched: Vec<usize> = Vec::new();
    for p in snapshot {
        let mut ntype = u32::MAX;
        if com_call_slot(p as *mut c_void, 35, (&mut ntype as *mut u32) as u64, 0, 0) >= 0
            && ntype == want_type
        {
            matched.push(p); // ownership transferred to IMFCollection
        } else {
            com_call_release(p as *mut c_void);
        }
    }
    std::ptr::write_unaligned(pp_coll, create_collection(matched));
    S_OK
}

unsafe extern "win64" fn topo_get_source_nodes(
    this: usize,
    pp_coll: *mut *mut c_void,
) -> HRESULT {
    topo_filter_collection(this, MF_TOPOLOGY_SOURCESTREAM_NODE, pp_coll)
}

unsafe extern "win64" fn topo_get_output_nodes(
    this: usize,
    pp_coll: *mut *mut c_void,
) -> HRESULT {
    topo_filter_collection(this, MF_TOPOLOGY_OUTPUT_NODE, pp_coll)
}

fn topo_vtable() -> &'static [usize; 43] {
    static VTBL: OnceLock<[usize; 43]> = OnceLock::new();
    VTBL.get_or_init(|| {
        let base = fill_attr_slots::<TopologyObj>(topo_qi as *const () as usize);
        let mut full = [0usize; 43];
        full[..33].copy_from_slice(&base);
        full[33] = topo_get_id as *const () as usize;
        full[34] = topo_add_node as *const () as usize;
        full[35] = topo_remove_node as *const () as usize;
        full[36] = topo_get_node_count as *const () as usize;
        full[37] = topo_get_node as *const () as usize;
        full[38] = topo_clear as *const () as usize;
        full[39] = topo_clone_from as *const () as usize;
        full[40] = topo_get_node_by_id as *const () as usize;
        full[41] = topo_get_source_nodes as *const () as usize;
        full[42] = topo_get_output_nodes as *const () as usize;
        register_vtable(full)
    })
}

pub(super) unsafe fn create_topology(pp_topo: *mut *mut c_void) -> HRESULT {
    if pp_topo.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_topo);
    let obj = Box::new(TopologyObj {
        hdr: AttrHeader {
            vtbl: topo_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(8),
        },
        topo_id: alloc_topo_id(),
        nodes: Mutex::new(Vec::new()),
    });
    std::ptr::write_unaligned(pp_topo, Box::into_raw(obj) as *mut c_void);
    S_OK
}
