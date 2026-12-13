//! Translate between a flat, uniquely identified stream list and the
//! original presentation descriptors accepted by each media source.

use super::*;
use crate::misc::mfplat::{
    attributes::{fill_attr_slots, qi_attr_common, AttrHeader, AttrStore},
    IID_IMFStreamDescriptor, MFCreatePresentationDescriptor,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::AtomicU32;

const DURATION: Guid = guid("6c990d33-bb8e-477a-8598-0d5d96fcd88a");
const TOTAL_FILE_SIZE: Guid = guid("6c990d34-bb8e-477a-8598-0d5d96fcd88a");

#[repr(C)]
struct Descriptor {
    attrs: AttrHeader,
    id: u32,
    original: ComPtr,
}

unsafe extern "win64" fn descriptor_qi(this: usize, iid: *const Guid, out: *mut Object) -> HRESULT {
    qi_attr_common(this, iid, out, Some(IID_IMFStreamDescriptor))
}

unsafe extern "win64" fn identifier(this: *const Descriptor, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned((*this).id);
    S_OK
}

unsafe extern "win64" fn handler(this: *const Descriptor, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // Share the actual handler. SetCurrentMediaType must configure the
    // member source, including when its handler is a caller-supplied COM object.
    com_call_slot((*this).original.as_ptr(), 34, out as u64, 0, 0)
}

pub(in crate::misc::mf) unsafe fn expose(original: ComPtr, id: u32) -> Hr<ComPtr> {
    static TABLE: OnceLock<[usize; 35]> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut slots = [0; 35];
        slots[..33].copy_from_slice(&fill_attr_slots::<Descriptor>(
            descriptor_qi as *const () as usize,
        ));
        slots[33] = identifier as *const () as usize;
        slots[34] = handler as *const () as usize;
        register_vtable(slots)
    });
    let child = original.as_ptr();
    let descriptor = Box::new(Descriptor {
        attrs: AttrHeader {
            vtbl: table.as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(4),
        },
        id,
        original,
    });
    let public = ComPtr::from_raw(Box::into_raw(descriptor).cast()).ok_or(E_UNEXPECTED)?;
    check_hr(com_call_slot(child, 32, public.as_ptr() as u64, 0, 0))?;
    Ok(public)
}

pub(super) struct Binding {
    pub public: ComPtr,
    default: bool,
}

pub(super) struct Member {
    pub source: ComPtr,
    original: ComPtr,
    streams: Range<usize>,
    pub by_id: HashMap<u32, usize>,
}

pub(super) struct Layout {
    pub members: Vec<Member>,
    pub streams: Vec<Binding>,
    pub master: ComPtr,
}

unsafe fn descriptor_at(pd: Object, i: usize) -> Hr<(bool, ComPtr)> {
    let mut selected = 0i32;
    let item = receive_com(|out| {
        com_call_slot(pd, 34, i as u64, addr_of_mut!(selected) as u64, out as u64)
    })?;
    Ok((selected != 0, item))
}

unsafe fn property(pd: Object, key: &Guid) -> Option<u64> {
    let mut value = 0u64;
    let hr = com_call_slot(
        pd,
        8,
        key as *const Guid as u64,
        addr_of_mut!(value) as u64,
        0,
    );
    (hr >= 0).then_some(value)
}

unsafe fn set_property(pd: Object, key: &Guid, value: Option<u64>) -> Hr<()> {
    if let Some(value) = value {
        check_hr(com_call_slot(pd, 22, key as *const Guid as u64, value, 0))?;
    }
    Ok(())
}

impl Layout {
    unsafe fn member_flags(source: &ComPtr) -> Hr<u32> {
        let flags = read_u32(source.as_ptr(), 7)?;
        if flags & 0x10 != 0 {
            // A new presentation may replace the entire descriptor map.
            log::warn!("MFCreateAggregateSource: member has multiple presentations ({flags:#x})");
            return Err(MF_E_UNSUPPORTED_REPRESENTATION);
        }
        Ok(flags)
    }

    pub(super) unsafe fn read(collection: Object) -> Hr<Self> {
        let count = read_u32(collection, 3)?;
        if count == 0 {
            return Err(E_INVALIDARG);
        }
        let mut members = Vec::new();
        let mut streams = Vec::new();
        let mut seen = HashSet::new();
        let mut duration = Some(0u64);
        let mut bytes = Some(0u64);
        for m in 0..count {
            let value =
                receive_com(|out| com_call_slot(collection, 4, u64::from(m), out as u64, 0))?;
            let source = value.query_interface(&IID_IMFMediaSource)?;
            // Each event generator may have a single pending subscriber.
            let identity = source.query_interface(&IID_IUnknown)?;
            if !seen.insert(identity.as_ptr() as usize) {
                return Err(E_INVALIDARG);
            }
            Self::member_flags(&source)?;
            let original = receive_com(|out| com_call_slot(source.as_ptr(), 8, out as u64, 0, 0))?;
            let n = read_u32(original.as_ptr(), 33)?;
            if n == 0 {
                return Err(E_INVALIDARG);
            }
            let end = streams
                .len()
                .checked_add(n as usize)
                .filter(|&len| len <= u32::MAX as usize)
                .ok_or(E_OUTOFMEMORY)?;
            let range = streams.len()..end;
            let mut by_id = HashMap::new();
            for i in 0..n {
                let (default, sd) = descriptor_at(original.as_ptr(), i as usize)?;
                let original_id = read_u32(sd.as_ptr(), 33)?;
                if by_id.insert(original_id, streams.len()).is_some() {
                    return Err(MF_E_INVALIDSTREAMNUMBER);
                }
                let public = expose(sd, streams.len() as u32 + 1)?;
                streams.push(Binding { public, default });
            }
            // With parallel playback the presentation ends at the end of
            // the longest member. Omit incomplete or overflowing metadata.
            duration = duration
                .zip(property(original.as_ptr(), &DURATION))
                .map(|(d, next)| d.max(next));
            bytes = bytes
                .zip(property(original.as_ptr(), &TOTAL_FILE_SIZE))
                .and_then(|(total, next)| total.checked_add(next));
            members.push(Member {
                source,
                original,
                streams: range,
                by_id,
            });
        }
        let public: Vec<_> = streams.iter().map(|s| s.public.as_ptr()).collect();
        let master = receive_com(|out| {
            MFCreatePresentationDescriptor(public.len() as u32, public.as_ptr(), out)
        })?;
        for (i, binding) in streams.iter().enumerate() {
            if binding.default {
                check_hr(com_call_slot(master.as_ptr(), 35, i as u64, 0, 0))?;
            }
        }
        if members.len() == 1 {
            check_hr(com_call_slot(
                members[0].original.as_ptr(),
                32,
                master.as_ptr() as u64,
                0,
                0,
            ))?;
        } else {
            set_property(master.as_ptr(), &DURATION, duration)?;
            set_property(master.as_ptr(), &TOTAL_FILE_SIZE, bytes)?;
        }
        Ok(Self {
            members,
            streams,
            master,
        })
    }

    pub(super) unsafe fn characteristics(&self) -> Hr<u32> {
        // CAN_SEEK, CAN_PAUSE and CAN_SKIP{FORWARD,BACKWARD} require
        // support from every source. IS_LIVE and HAS_SLOW_SEEK propagate
        // when any member has that property.
        let mut capabilities = 0xe6; // Includes DOES_NOT_USE_NETWORK.
        let mut restrictions = 0;
        for member in &self.members {
            let flags = Self::member_flags(&member.source)?;
            capabilities &= flags;
            restrictions |= flags & 9;
        }
        Ok(capabilities | restrictions)
    }

    /// Validate the complete selection before touching a member. Independent
    /// presentation clones can select different subsets of the same streams.
    pub(super) unsafe fn plan(&self, pd: Object) -> Hr<Vec<Option<ComPtr>>> {
        if read_u32(pd, 33)? as usize != self.streams.len() {
            return Err(E_INVALIDARG);
        }
        let mut selected = Vec::with_capacity(self.streams.len());
        for (i, binding) in self.streams.iter().enumerate() {
            let (enabled, sd) = descriptor_at(pd, i)?;
            if sd.query_interface(&IID_IUnknown)?.as_ptr() != binding.public.as_ptr() {
                return Err(MF_E_INVALIDSTREAMNUMBER);
            }
            selected.push(enabled);
        }
        if !selected.iter().any(|s| *s) {
            return Err(MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED);
        }
        let mut result = Vec::with_capacity(self.members.len());
        for member in &self.members {
            let sel = &selected[member.streams.clone()];
            if !sel.iter().any(|s| *s) {
                result.push(None);
                continue;
            }
            let local =
                receive_com(|out| com_call_slot(member.original.as_ptr(), 37, out as u64, 0, 0))?;
            for (i, &enabled) in sel.iter().enumerate() {
                let slot = if enabled { 35 } else { 36 };
                check_hr(com_call_slot(local.as_ptr(), slot, i as u64, 0, 0))?;
            }
            result.push(Some(local));
        }
        Ok(result)
    }
}
