//! A segment retains the caller's topology for GetPresentationContext. The
//! topology provider returns a deep clone with the sequencer as source.
//! Cloning an IMFPresentationDescriptor retains its IMFStreamDescriptor
//! identities, so even two occurrences of the same input remain distinct.

use super::*;
use crate::com::IID_IUnknown;
use crate::misc::mf::{
    aggregate::descriptors::expose, MFCreateAggregateSource, MFCreateTopology,
    MF_TOPOLOGY_SOURCESTREAM_NODE, MF_TOPONODE_PRESENTATION_DESCRIPTOR, MF_TOPONODE_SOURCE,
    MF_TOPONODE_STREAM_DESCRIPTOR,
};
use crate::misc::mferror::{
    MF_E_INVALIDSTREAMNUMBER, MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED, MF_E_TOPO_UNSUPPORTED,
    MF_E_UNSUPPORTED_REPRESENTATION,
};
use crate::misc::mfplat::{
    IID_IMFPresentationDescriptor, IID_IMFStreamDescriptor, MFCreateCollection,
    MFCreatePresentationDescriptor,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::AtomicBool;

pub(super) const ELEMENT_ID: Guid = guid("835c58ef-e075-4bc7-bcba-4de000df9ae6");

pub(super) struct Backend {
    pub(super) source: ComPtr,
    pub(super) members: BTreeMap<usize, ComPtr>,
    pub(super) subscribed: AtomicBool,
    master: ComPtr,
    // Identity of the native source and its native stream ID -> aggregate index.
    offsets: HashMap<(usize, u32), u32>,
}

struct Binding {
    node: u16,
    aggregate_index: u32,
    aggregate_id: u32,
    descriptor: ComPtr,
}

pub(super) struct Segment {
    pub(super) id: u32,
    pub(super) backend: Arc<Backend>,
    pub(super) original: ComPtr,
    pub(super) master: ComPtr,
    snapshot: ComPtr,
    streams: Vec<Binding>,
}

/// Retain only the identifying stream of a canceled, previously announced
/// presentation. Its descriptor clones remain distinguishable after removal.
pub(super) struct Canceled {
    pub(super) id: u32,
    pub(super) first: ComPtr,
}

unsafe fn descriptor(pd: Object, index: u32) -> Hr<(bool, ComPtr)> {
    let mut selected = 0i32;
    let stream = receive_com(|p| {
        com_call_slot(
            pd,
            34,
            index as u64,
            &mut selected as *mut i32 as u64,
            p as u64,
        )
    })?;
    Ok((selected != 0, stream))
}

pub(super) unsafe fn identity(pd: Object) -> Hr<ComPtr> {
    if pd.is_null() {
        return Err(E_INVALIDARG);
    }
    let (_, first) = descriptor(pd, 0).map_err(|_| E_INVALIDARG)?;
    first.query_interface(&IID_IUnknown)
}

pub(super) unsafe fn count(topology: Object) -> Hr<u16> {
    let mut count = 0u16;
    check_hr(com_call_slot(
        topology,
        36,
        &mut count as *mut u16 as u64,
        0,
        0,
    ))?;
    Ok(count)
}

pub(super) unsafe fn node(topology: Object, index: u16) -> Hr<ComPtr> {
    receive_com(|p| com_call_slot(topology, 37, index as u64, p as u64, 0))
}

pub(super) unsafe fn get(target: Object, key: &Guid, iid: &Guid) -> Hr<ComPtr> {
    receive_com(|p| {
        com_call_slot(
            target,
            17,
            key as *const Guid as u64,
            iid as *const Guid as u64,
            p as u64,
        )
    })
}

pub(super) unsafe fn set(target: Object, key: &Guid, object: Object) -> Hr<()> {
    check_hr(com_call_slot(
        target,
        27,
        key as *const Guid as u64,
        object as u64,
        0,
    ))
}

unsafe fn clone_topology(original: Object) -> Hr<ComPtr> {
    let graph = receive_com(|p| MFCreateTopology(p))?;
    check_hr(com_call_slot(graph.as_ptr(), 39, original as u64, 0, 0))?;
    if count(graph.as_ptr())? != count(original)? {
        return Err(MF_E_TOPO_UNSUPPORTED);
    }
    Ok(graph)
}

impl Backend {
    unsafe fn for_members(owner: &Sequence, members: BTreeMap<usize, ComPtr>) -> Hr<Arc<Self>> {
        {
            let state = owner.lock();
            state.active()?;
            for old in &state.backends {
                if old.members.keys().eq(members.keys()) {
                    // Reuse the subscriber for duplicate playlist entries.
                    return Ok(old.clone());
                }
                if members.keys().any(|key| old.members.contains_key(key)) {
                    // IMFMediaEventGenerator permits one outstanding subscriber.
                    log::warn!(target:"mf", "MFCreateSequencerSource cannot share a native source across overlapping aggregate groups");
                    return Err(MF_E_UNSUPPORTED_REPRESENTATION);
                }
            }
        }
        let mut offsets = HashMap::new();
        let collection = receive_com(|p| MFCreateCollection(p))?;
        for (&key, source) in &members {
            let pd = receive_com(|p| com_call_slot(source.as_ptr(), 8, p as u64, 0, 0))?;
            let n = number(pd.as_ptr(), 33)?;
            for index in 0..n {
                let (_, sd) = descriptor(pd.as_ptr(), index)?;
                let id = number(sd.as_ptr(), 33)?;
                let offset = u32::try_from(offsets.len()).map_err(|_| E_OUTOFMEMORY)?;
                if offsets.insert((key, id), offset).is_some() {
                    return Err(MF_E_INVALIDSTREAMNUMBER);
                }
            }
            check_hr(com_call_slot(
                collection.as_ptr(),
                5,
                source.as_ptr() as u64,
                0,
                0,
            ))?;
        }
        let source = receive_com(|p| MFCreateAggregateSource(collection.as_ptr(), p))?;
        let master = receive_com(|p| com_call_slot(source.as_ptr(), 8, p as u64, 0, 0))?;
        if number(master.as_ptr(), 33)? as usize != offsets.len() {
            return Err(MF_E_INVALIDSTREAMNUMBER);
        }
        Ok(Arc::new(Self {
            source,
            members,
            subscribed: AtomicBool::new(false),
            master,
            offsets,
        }))
    }
}

impl Segment {
    pub(super) unsafe fn build(owner: &Sequence, id: u32, topology: Object) -> Hr<Arc<Self>> {
        let original = ComPtr::retain(topology).ok_or(E_INVALIDARG)?;
        let snapshot = clone_topology(topology)?;
        let mut members = BTreeMap::new();
        let mut input = Vec::new();
        for index in 0..count(snapshot.as_ptr())? {
            let source_node = node(snapshot.as_ptr(), index)?;
            let ptr = source_node.as_ptr();
            if number(ptr, 35)? != MF_TOPOLOGY_SOURCESTREAM_NODE {
                continue;
            }
            let source = get(ptr, &MF_TOPONODE_SOURCE, &IID_IMFMediaSource)?;
            let pd = get(
                ptr,
                &MF_TOPONODE_PRESENTATION_DESCRIPTOR,
                &IID_IMFPresentationDescriptor,
            )?;
            let sd = get(
                ptr,
                &MF_TOPONODE_STREAM_DESCRIPTOR,
                &IID_IMFStreamDescriptor,
            )?;
            let key = source.query_interface(&IID_IUnknown)?.as_usize();
            if key == owner as *const _ as usize {
                return Err(E_INVALIDARG);
            }
            let stream_id = number(sd.as_ptr(), 33)?;
            let mut found = false;
            for i in 0..number(pd.as_ptr(), 33)? {
                let (_, listed) = descriptor(pd.as_ptr(), i)?;
                if number(listed.as_ptr(), 33)? == stream_id {
                    found = true;
                    break;
                }
            }
            if !found {
                return Err(MF_E_INVALIDSTREAMNUMBER);
            }
            members.entry(key).or_insert(source);
            input.push((index, (key, stream_id)));
        }
        if input.is_empty() {
            return Err(MF_E_TOPO_UNSUPPORTED);
        }
        let backend = Backend::for_members(owner, members)?;
        let mut streams = Vec::with_capacity(input.len());
        let mut seen = HashSet::new();
        for (node, key) in input {
            let aggregate_index = *backend.offsets.get(&key).ok_or(MF_E_INVALIDSTREAMNUMBER)?;
            if !seen.insert(aggregate_index) {
                return Err(MF_E_INVALIDSTREAMNUMBER);
            }
            let (_, sd) = descriptor(backend.master.as_ptr(), aggregate_index)?;
            let aggregate_id = number(sd.as_ptr(), 33)?;
            let descriptor = expose(sd, streams.len() as u32 + 1)?;
            streams.push(Binding {
                node,
                aggregate_index,
                aggregate_id,
                descriptor,
            });
        }
        let pointers: Vec<_> = streams.iter().map(|b| b.descriptor.as_ptr()).collect();
        let master = receive_com(|p| {
            MFCreatePresentationDescriptor(pointers.len() as u32, pointers.as_ptr(), p)
        })?;
        check_hr(com_call_slot(
            backend.master.as_ptr(),
            32,
            master.as_ptr() as u64,
            0,
            0,
        ))?;
        for index in 0..streams.len() {
            check_hr(com_call_slot(master.as_ptr(), 35, index as u64, 0, 0))?;
        }
        Ok(Arc::new(Self {
            id,
            backend,
            original,
            snapshot,
            master,
            streams,
        }))
    }

    pub(super) fn matches(&self, first: &ComPtr) -> bool {
        self.streams[0].descriptor.as_ptr() == first.as_ptr()
    }

    pub(super) fn canceled(&self) -> Canceled {
        Canceled {
            id: self.id,
            first: self.streams[0].descriptor.clone(),
        }
    }

    pub(super) unsafe fn presentation(&self) -> Hr<ComPtr> {
        receive_com(|p| com_call_slot(self.master.as_ptr(), 37, p as u64, 0, 0))
    }

    pub(super) unsafe fn topology(&self, source: Object, pd: Object) -> Hr<ComPtr> {
        self.selection(pd)?;
        let result = clone_topology(self.snapshot.as_ptr())?;
        for binding in &self.streams {
            let target = node(result.as_ptr(), binding.node)?;
            set(target.as_ptr(), &MF_TOPONODE_SOURCE, source)?;
            set(target.as_ptr(), &MF_TOPONODE_PRESENTATION_DESCRIPTOR, pd)?;
            set(
                target.as_ptr(),
                &MF_TOPONODE_STREAM_DESCRIPTOR,
                binding.descriptor.as_ptr(),
            )?;
            check_hr(com_call_slot(
                target.as_ptr(),
                21,
                &ELEMENT_ID as *const Guid as u64,
                self.id as u64,
                0,
            ))?;
        }
        Ok(result)
    }

    pub(super) unsafe fn descriptor(&self, stream: Object) -> Hr<ComPtr> {
        let sd = receive_com(|p| com_call_slot(stream, 8, p as u64, 0, 0))?;
        let id = number(sd.as_ptr(), 33)?;
        self.streams
            .iter()
            .find(|b| b.aggregate_id == id)
            .map(|b| b.descriptor.clone())
            .ok_or(MF_E_INVALIDSTREAMNUMBER)
    }

    pub(super) unsafe fn selection(&self, pd: Object) -> Hr<Vec<u32>> {
        if number(pd, 33)? as usize != self.streams.len() {
            return Err(E_INVALIDARG);
        }
        let mut selected = Vec::new();
        for (index, binding) in self.streams.iter().enumerate() {
            let (enabled, sd) = descriptor(pd, index as u32)?;
            if sd.query_interface(&IID_IUnknown)?.as_ptr() != binding.descriptor.as_ptr() {
                return Err(E_INVALIDARG);
            }
            if enabled {
                selected.push(binding.aggregate_index);
            }
        }
        Ok(selected)
    }

    pub(super) unsafe fn selected(&self, pd: Object) -> Hr<ComPtr> {
        let selected: HashSet<_> = self.selection(pd)?.into_iter().collect();
        if selected.is_empty() {
            return Err(MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED);
        }
        let native =
            receive_com(|p| com_call_slot(self.backend.master.as_ptr(), 37, p as u64, 0, 0))?;
        for i in 0..number(native.as_ptr(), 33)? {
            let slot = if selected.contains(&i) { 35 } else { 36 };
            check_hr(com_call_slot(native.as_ptr(), slot, i as u64, 0, 0))?;
        }
        Ok(native)
    }
}
