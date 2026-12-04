//! The normal barrier lookup accepts interior handles, caches raw CPU pointers and
//! only tracks resource heaps. Here both heaps must match the current base exactly,
//! and storage must remain live throughout each checked copy.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

use dxil_metal::linear::{Bindings, LinearPlan, Source, UPLOAD_ALIGNMENT};
use dxil_metal::runtime::{DescriptorTableEntry as Entry, DESCRIPTOR_TABLE_ENTRY_SIZE};
use dxil_metal::RootSignature;
use objc2::rc::Retained;
use objc2_metal::MTLBuffer;

use crate::metal::binding::{self, RootState, UploadRing};
use crate::metal::descriptor::{heap_kind, DescriptorHeap};
use crate::metal::resource::{self, MtlBuffer, ResRegistry};
use crate::metal::views;

// Track explicit writes even when RootState deduplicates an identical value. A zero
// in its initial image is not proof the caller supplied a constant.
pub(in crate::metal) struct Written(Box<[u64]>);

fn low_bits(n: u32) -> u64 {
    u64::MAX.checked_shl(n).map_or(u64::MAX, |v| !v)
}

impl Written {
    pub(in crate::metal) fn new(n: usize) -> Self {
        Self(vec![0; n].into_boxed_slice())
    }

    pub(in crate::metal) fn mark(&mut self, param: usize, dest: u32, count: u32) {
        self.0[param] |= low_bits(count).checked_shl(dest).unwrap_or(0);
    }

    pub(in crate::metal) fn contains(&self, param: usize, word: u32) -> bool {
        self.0
            .get(param)
            .is_some_and(|bits| bits & 1u64.checked_shl(word).unwrap_or(0) != 0)
    }

    pub(in crate::metal) fn forget(&mut self, param: usize, dest: u32, count: u32) {
        if let Some(bits) = self.0.get_mut(param) {
            *bits &= !low_bits(count).checked_shl(dest).unwrap_or(0);
        }
    }

    pub(in crate::metal) fn invalidate(&mut self, param: usize) {
        if let Some(bits) = self.0.get_mut(param) {
            *bits = 0;
        }
    }

    pub(in crate::metal) fn invalidate_tables(&mut self, mut mask: u64) {
        while mask != 0 {
            self.invalidate(mask.trailing_zeros() as usize);
            mask &= mask - 1;
        }
    }
}

struct Heap {
    base: u64,
    sampler: bool,
    count: u32,
    cpu: *const Entry,
    _buffer: Retained<MtlBuffer>,
}

// As in DescriptorHeap, Metal permits sharing the buffer. Each lookup pins storage
// and reads only static slots. No Rust slice aliases the whole heap.
unsafe impl Send for Heap {}
unsafe impl Sync for Heap {}

fn heaps() -> &'static RwLock<HashMap<u64, Arc<Heap>>> {
    static LIVE: OnceLock<RwLock<HashMap<u64, Arc<Heap>>>> = OnceLock::new();
    LIVE.get_or_init(Default::default)
}

pub(in crate::metal) fn register_heap(heap: &DescriptorHeap) {
    use objc2::Message;
    let buffer = heap.buffer().unwrap().retain();
    heaps().write().unwrap().insert(
        heap.gpu_base,
        Arc::new(Heap {
            base: heap.gpu_base,
            sampler: heap.kind == heap_kind::SAMPLER,
            count: heap.count,
            cpu: buffer.contents().as_ptr().cast(),
            _buffer: buffer,
        }),
    );
}

pub(in crate::metal) fn forget_heap(base: u64) {
    heaps().write().unwrap().remove(&base);
}

fn slot(base: u64, table: u64, index: u32, count: usize) -> Result<usize, String> {
    let stride = DESCRIPTOR_TABLE_ENTRY_SIZE as u64;
    let delta = table.checked_sub(base).ok_or("table before bound heap")?;
    if base == 0 || !delta.is_multiple_of(stride) {
        return Err("invalid descriptor table alignment or heap".into());
    }
    let i = delta / stride + u64::from(index);
    if i >= count as u64 {
        return Err(format!(
            "descriptor {i} outside bound heap of {count} entries"
        ));
    }
    Ok(i as usize)
}

/// Immutable, relocated descriptor bytes at the moment of a replay dispatch. The base
/// and table pointers in the root must use the same address space. Resource pointers
/// and IDs inside entries must already refer to live replay allocations.
#[derive(Clone, Copy)]
pub struct HeapImage<'a> {
    pub base: u64,
    pub entries: &'a [Entry],
}

enum Tables<'a> {
    Live([Option<&'a Heap>; 2]),
    Snapshot([Option<HeapImage<'a>>; 2]),
}

struct Resolver<'a> {
    tables: Tables<'a>,
    samplers: &'a (u64, Vec<Entry>),
    resources: &'a ResRegistry,
}

impl Bindings for Resolver<'_> {
    fn table(&self, sampler: bool, table: u64, index: u32) -> Result<Entry, String> {
        match self.tables {
            Tables::Snapshot(images) => {
                let image = images[sampler as usize].ok_or("missing frozen heap")?;
                Ok(image.entries[slot(image.base, table, index, image.entries.len())?])
            }
            Tables::Live(bound) => {
                let heap = bound[sampler as usize]
                    .filter(|h| h.sampler == sampler)
                    .ok_or("missing or wrong bound shader-visible heap")?;
                let i = slot(heap.base, table, index, heap.count as usize)?;
                // SAFETY: the Arc pins this shared MTLBuffer. Only encode_live can
                // reach here, after rejecting every selected volatile range. D3D12
                // requires static descriptors to stay unchanged from binding through
                // final execution. Never borrow a slice covering mutable neighbors.
                Ok(unsafe { heap.cpu.add(i).read_unaligned() })
            }
        }
    }

    fn static_sampler(&self, base: u64, index: u32) -> Result<Entry, String> {
        if base != self.samplers.0 {
            return Err("static sampler table does not belong to the root".into());
        }
        self.samplers
            .1
            .get(index as usize)
            .copied()
            .ok_or_else(|| "missing static sampler".into())
    }

    fn buffer(&self, va: u64, writable: bool) -> Option<(usize, u64)> {
        self.resources.linear_buffer(va, writable)
    }

    fn texture_2d(&self, id: u64, writable: bool) -> Option<usize> {
        self.resources.linear_texture(id, writable)
    }

    fn sampler(&self, id: u64) -> bool {
        views::known_sampler(id)
    }
}

/// Shared Metal upload adapter for MSC and compiler-assigned [LinearPlan] offsets.
/// Call [super::enable_binding_tracking] at startup or set PORT_SHADER_LINEAR=1.
/// Keep the command allocator, heaps and resources alive as for the original command.
/// Bind the returned address at index 2 only with the matching flat PSO.
pub struct LinearEncoder {
    plan: LinearPlan,
    samplers: (u64, Vec<Entry>),
    required: Vec<(usize, u64)>,
}

impl LinearEncoder {
    pub fn new(rs: &RootSignature, plan: LinearPlan) -> Result<Self, String> {
        if !super::track_bindings() {
            return Err("linear resource tracking was disabled at startup".into());
        }
        if plan.root_hash() != rs.hash() {
            return Err("linear plan and root signature differ".into());
        }
        let mut required = Vec::new();
        for binding in plan.bindings() {
            let offset = match binding.source {
                Source::StaticSampler { .. } => continue,
                Source::Table { offset, .. }
                | Source::RootBuffer { offset }
                | Source::Constants { offset, .. } => offset,
            };
            let (i, p) = rs
                .layout()
                .parameters
                .iter()
                .enumerate()
                .find(|(_, p)| p.offset == offset)
                .ok_or("missing source parameter")?;
            if i >= 64 || p.size > 256 {
                return Err(format!("root parameter {i} exceeds D3D12 limits"));
            }
            let mask = (i, low_bits(p.size / 4));
            if !required.contains(&mask) {
                required.push(mask);
            }
        }
        Ok(Self {
            plan,
            samplers: binding::static_sampler_entries(rs)?,
            required,
        })
    }

    pub fn plan(&self) -> &LinearPlan {
        &self.plan
    }

    /// Direct dispatch only. Pass the exact bound resource and sampler heap bases.
    pub fn upload_live(
        &self,
        ring: &mut UploadRing,
        root: &RootState,
        bound: [u64; 2],
    ) -> Result<u64, String> {
        // Release the registry before allocator, residency and resource lookups.
        let pinned = {
            let live = heaps().read().unwrap();
            bound.map(|base| live.get(&base).cloned())
        };
        self.upload(
            ring,
            root,
            Tables::Live(pinned.each_ref().map(Option::as_deref)),
        )
    }

    /// Isolated replay only. Supply final resource and sampler tables by value, after
    /// all late descriptor updates. Never infer these from a recorded volatile heap.
    pub fn upload_snapshot(
        &self,
        ring: &mut UploadRing,
        root: &RootState,
        images: [Option<HeapImage<'_>>; 2],
    ) -> Result<u64, String> {
        self.upload(ring, root, Tables::Snapshot(images))
    }

    fn upload(
        &self,
        ring: &mut UploadRing,
        root: &RootState,
        tables: Tables<'_>,
    ) -> Result<u64, String> {
        if root.rs_hash != self.plan.root_hash()
            || root.rs.as_ref().map(|r| r.hash()) != Some(self.plan.root_hash())
        {
            return Err("bound root signature differs from linear plan".into());
        }
        let bytes = root.argument_image().ok_or("missing compute root image")?;
        let written = root
            .written
            .as_ref()
            .ok_or("missing root write tracking")?;
        for &(i, mask) in &self.required {
            if written.0.get(i).is_none_or(|bits| bits & mask != mask) {
                return Err(format!("root parameter {i} needs an explicit rebind"));
            }
        }
        // Never rewrite a previous dispatch, even when only inline constants changed
        // (bind_gen omits them). A declined dispatch publishes no address.
        ring.try_upload(self.plan.upload_bytes(), UPLOAD_ALIGNMENT, |gpu, dst| {
            resource::with_resource_registry(|resources| {
                let resolver = Resolver {
                    tables,
                    samplers: &self.samplers,
                    resources,
                };
                match resolver.tables {
                    Tables::Live(_) => self.plan.encode_live(bytes, &resolver, gpu, dst),
                    Tables::Snapshot(_) => self.plan.encode_snapshot(bytes, &resolver, gpu, dst),
                }
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_writes_and_invalidation_cover_all_64_dwords() {
        let mut w = Written::new(64);
        w.mark(0, 0, 64);
        w.mark(63, 63, 1);
        assert_eq!(w.0[0], u64::MAX);
        assert_eq!(w.0[63], 1 << 63);
        w.invalidate_tables(1);
        assert_eq!(w.0[0], 0);
        w.mark(63, 0, 63);
        assert_eq!(w.0[63], u64::MAX);
        w.forget(63, 62, 1);
        assert!(w.contains(63, 61) && !w.contains(63, 62) && w.contains(63, 63));
        assert!(!w.contains(63, 64) && !w.contains(64, 0));
        w.forget(63, 0, 64);
        assert_eq!(w.0[63], 0);
        w.mark(63, 0, 64);
        w.invalidate(63);
        assert_eq!(w.0[63], 0);
    }

    #[test]
    fn heap_indices_check_the_table_itself_before_adding_the_range() {
        assert_eq!(slot(4096, 4120, 2, 4), Ok(3));
        assert!(slot(4096, 4072, 1, 4).is_err());
        assert!(slot(4096, 4104, 0, 4).is_err());
        assert!(slot(4096, 4120, 3, 4).is_err());
        assert!(slot(4096, 4096, u32::MAX, 4).is_err());
        assert!(slot(0, 0, 0, 1).is_err());
    }
}
