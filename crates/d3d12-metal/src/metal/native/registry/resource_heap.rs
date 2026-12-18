//! Resource heaps whose bridge owns every descriptor write. The GPU sees
//! the ordinary 24-byte ABI. Native admission also gets the exact creation
//! result, even when different views have identical bytes. Raw heaps keep
//! the conservative lookup by encoding.
//!
//! D3D descriptor copies happen immediately on the CPU and may span several
//! staging heaps. Volatile destinations can change up to submission. Callers
//! must synchronize conflicting accesses and keep submitted slots stable.
//! See https://learn.microsoft.com/windows/win32/direct3d12/copying-descriptors
//! and https://learn.microsoft.com/windows/win32/direct3d12/root-signature-version-1-1.

use super::{
    enabled, live_cell, registry, slot_writes::CopyHints, BoundHeap, Class, Fact, Generation, Pins,
    Registry, Resident, Resource, Slot, View, LIVE_RESOURCE_HEAPS, LIVE_SAMPLER_HEAPS,
};
use crate::metal::native::record::{Check, Source};
use crate::metal::{
    descriptor::{self, heap_kind, DescriptorHeap, UavClearLookup},
    views::{self, Encoded, Entry},
};
use dxil_metal::native_dxil::{ResourceAccess, ResourceKind};
use std::{
    cell::Cell,
    collections::HashMap,
    ops::Range,
    sync::{Arc, Mutex, OnceLock},
};

mod texture;
use texture::Null;

/// Playback has the original D3D description but no live publication yet.
/// Apply the same view and component checks as a managed texture null.
#[cfg(target_os = "macos")]
pub(in crate::metal) fn compatible_null_texture(
    words: &[u32; 10],
    access: &ResourceAccess,
) -> bool {
    let desc = std::array::from_fn(|i| words[i / 4].to_le_bytes()[i % 4]);
    Null::from_desc(Class::Srv, Some(&desc)).texture(access)
}

const STRIDE: usize = size_of::<Entry>();

#[derive(Clone, Copy)]
enum Origin {
    Null(Null),
    View(Generation),
    // CBVs and acceleration structure SRVs are created from GPU addresses.
    Address(Generation),
}

struct UavDescPool {
    entries: Vec<[u8; 40]>,
    index: HashMap<[u8; 40], u32>,
}

fn uav_pool() -> &'static Mutex<UavDescPool> {
    static POOL: OnceLock<Mutex<UavDescPool>> = OnceLock::new();
    POOL.get_or_init(|| {
        Mutex::new(UavDescPool {
            entries: Vec::new(),
            index: HashMap::new(),
        })
    })
}

fn intern_uav_desc(desc: Option<&[u8; 40]>) -> u32 {
    let Some(d) = desc else {
        return 0;
    };
    let mut pool = uav_pool().lock().unwrap();
    if let Some(&id) = pool.index.get(d) {
        return id;
    }
    let id = (pool.entries.len() + 1) as u32;
    pool.entries.push(*d);
    pool.index.insert(*d, id);
    id
}

fn resolve_uav_desc(id: u32) -> Option<[u8; 40]> {
    let idx = id.checked_sub(1)? as usize;
    uav_pool().lock().unwrap().entries.get(idx).copied()
}

#[derive(Clone, Copy)]
#[repr(u8)]
enum WriteTag {
    NullOther = 1,
    NullRaw = 2,
    NullTex2d = 3,
    NullTex3d = 4,
    View = 5,
    Address = 6,
}

// Packed 16-byte provenance record (down from 24 B) with a `#[repr(u8)]` tag
// carrying 249 niches so `Option<StoredFact<Write>>` stays 16 B (1 KiB/page).
#[derive(Clone, Copy)]
pub(super) struct Write {
    tag: WriteTag,
    class: Class,
    // Interned index into `uav_pool()` (`0` = `None`), preserving the original
    // 40-byte range for `ClearUnorderedAccessView`.
    uav: u32,
    payload: u64,
}

impl Write {
    #[inline(always)]
    fn new(class: Class, uav: u32, origin: Origin) -> Self {
        let (tag, payload) = match origin {
            Origin::Null(Null::Other) => (WriteTag::NullOther, 0),
            Origin::Null(Null::Raw) => (WriteTag::NullRaw, 0),
            Origin::Null(Null::Texture2d(dxgi)) => (WriteTag::NullTex2d, dxgi as u64),
            Origin::Null(Null::Texture3d(dxgi)) => (WriteTag::NullTex3d, dxgi as u64),
            Origin::View(g) => (WriteTag::View, g.get()),
            Origin::Address(g) => (WriteTag::Address, g.get()),
        };
        Self { tag, class, uav, payload }
    }

    #[inline(always)]
    fn origin(self) -> Origin {
        match self.tag {
            WriteTag::NullOther => Origin::Null(Null::Other),
            WriteTag::NullRaw => Origin::Null(Null::Raw),
            WriteTag::NullTex2d => Origin::Null(Null::Texture2d(self.payload as u32)),
            WriteTag::NullTex3d => Origin::Null(Null::Texture3d(self.payload as u32)),
            WriteTag::View => Origin::View(Generation::from_raw(self.payload).unwrap()),
            WriteTag::Address => Origin::Address(Generation::from_raw(self.payload).unwrap()),
        }
    }
}

pub(super) type ReadGuard<'a> = super::slot_writes::ReadGuard<'a, Write>;

#[derive(Clone, Copy)]
pub(in crate::metal::native) enum Read<'a> {
    Raw(&'a Arc<Resident>, Slot),
    Texture(&'a Arc<Resident>, Slot, (u32, u32), (u32, u32)),
}

type IndexedRead<'a> = Result<Read<'a>, &'static str>;
type IndexedWrite = Result<Option<(Generation, Slot)>, &'static str>;

// Only a pinned, bounds-checked managed heap can supply these CPU addresses.
#[derive(PartialEq)]
pub(in crate::metal::native) struct IndexedRange(Range<usize>);

impl IndexedRange {
    #[cfg(feature = "experimental-indexed-suffixes")]
    pub(in crate::metal::native) fn suffix_offset(&self, inside: &Self) -> Option<u32> {
        if self.0.end != inside.0.end || inside.0.is_empty() {
            return None;
        }
        let bytes = inside.0.start.checked_sub(self.0.start)?;
        if bytes == 0 || bytes % STRIDE != 0 {
            return None;
        }
        u32::try_from(bytes / STRIDE).ok()
    }

    pub(in crate::metal::native) fn count(&self) -> u32 {
        // The pinned heap has a u32 slot count in both cases.
        (self.0.len() / STRIDE) as u32
    }
}

impl Registry {
    // A scheduling hint only. Look at the synchronized write log, never
    // mutable descriptor memory, and repeat normal admission at submission.
    pub(super) fn copy_hint(&self, c: &Check, target: &Arc<Resident>) -> bool {
        let Source::Table { heap, table } = c.source else {
            return false;
        };
        let Some(delta) = table.checked_sub(heap.base) else {
            return false;
        };
        let Ok(h) = self.bound_heap(heap, heap_kind::CBV_SRV_UAV) else {
            return false;
        };
        let dxil_metal::native_dxil::Binding::Table { index, .. } = c.access.binding else {
            return false;
        };
        let Some(slot) = delta.checked_add(u64::from(index) * STRIDE as u64) else {
            return false;
        };
        if slot % STRIDE as u64 != 0 || slot >= u64::from(h.count) * STRIDE as u64 {
            return false;
        }
        let addr = h.cpu + slot as usize;
        if let Some(Ok(Some((w, bytes)))) =
            LIVE_RESOURCE_HEAPS.with_read(|heaps| heaps.recorded(addr))
        {
            if w.class == Class::Srv {
                if let Origin::View(g) = w.origin() {
                    return self
                        .publication(
                            (Class::Srv, super::super::views::slot(bytes)),
                            Some(g),
                            "missing copy source",
                        )
                        .is_ok_and(|p| Arc::ptr_eq(&p.owner, target));
                }
            }
            return false;
        }
        if super::compat_relaxed_placements() {
            let live_slot = unsafe { (addr as *const Slot).read_unaligned() };
            return self
                .publication((Class::Srv, live_slot), None, "missing copy source")
                .is_ok_and(|p| Arc::ptr_eq(&p.owner, target));
        }
        false
    }

    pub(in crate::metal::native) fn managed_texture_null(
        &self,
        address: Option<usize>,
        access: &ResourceAccess,
    ) -> Result<bool, String> {
        let addr = address.ok_or("missing texture slot")?;
        let Some(res) = LIVE_RESOURCE_HEAPS.with_read(|heaps| {
            if !heaps.contains(addr) {
                return Err("dispatch image needs a managed SRV slot for zero bytes".to_string());
            }
            Ok(matches!(
                heaps.get(addr, Slot::NULL.to_bytes())?,
                Some(w) if w.class == Class::Srv && matches!(w.origin(), Origin::Null(null) if null.texture(access))
            ))
        }) else {
            return Err("dispatch image needs a managed SRV slot for zero bytes".into());
        };
        res
    }

    // An untyped zero is never evidence of a null for a second consumer,
    // even through another table base, descriptor class or direct heap.
    pub(in crate::metal::native) fn check_excluded_zeros(
        &self,
        addresses: &std::collections::BTreeSet<usize>,
        checks: &[Check],
        keep: &mut Pins,
    ) -> Result<(), String> {
        if addresses.is_empty() {
            return Ok(());
        }
        for c in checks {
            if c.axis == super::super::axis::Use::Unused || c.access.class == Class::Sampler {
                continue;
            }
            let Source::Table { heap, table } = c.source else {
                continue;
            };
            let (base, span) = self.slot_range(heap, table, &c.access, c.required_slots, keep)?;
            let range = base + span.start as usize * STRIDE..base + span.end as usize * STRIDE;
            if addresses.range(range).next().is_some() {
                return Err(c.diagnostic("another access needs the excluded zero slot".into()));
            }
        }
        Ok(())
    }

    // Only a successful null write can stand in for a texture in a
    // managed array table. Fresh zeroes and invalidated copies are holes.
    pub(in crate::metal::native) fn check_array_null(
        &self,
        address: Option<usize>,
        check: &Check,
    ) -> Result<(), String> {
        let access = &check.access;
        let addr = address.ok_or("missing array UAV slot")?;
        let Some(entry) = LIVE_RESOURCE_HEAPS.with_read(|heaps| {
            if !heaps.contains(addr) {
                return Ok::<_, &'static str>(None);
            }
            Ok(Some(heaps.get(addr, Slot::NULL.to_bytes())?))
        }) else {
            return Ok(());
        };
        let Some(found) = entry? else {
            // Raw heaps cannot request a projection or share coherent IDs.
            return Ok(());
        };
        let Some(w) = found.filter(|w| w.class == Class::Uav && matches!(w.origin(), Origin::Null(_)))
        else {
            return Err("missing explicit array UAV null write".into());
        };
        let uav = w.uav;
        let Some(d) = resolve_uav_desc(uav) else {
            return Err("missing explicit array UAV null write".into());
        };
        let w =
            std::array::from_fn(|i| u32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap()));
        if !super::super::array_uav::null_matches(w, access) {
            return Err("incompatible array UAV null description".into());
        }
        if access.texel_load && super::super::array_uav::additional(w[0], access) {
            use super::super::read_write;
            read_write::require_device(check, crate::format::info(w[0]).name, read_write::tier())?;
        }
        Ok(())
    }

    /// Also protect ordinary consumers of these slots. The same slot can
    /// have different registers, table starts and argument offsets. Resolve
    /// each range on the pinned heap without walking any unwritten memory.
    pub(in crate::metal::native) fn indexed_ranges(
        &self,
        group: &[Check],
        keep: &mut Pins,
    ) -> Result<Vec<Range<usize>>, String> {
        let mut ranges: Vec<Range<usize>> = Vec::new();
        for c in group.iter().filter(|c| c.access.guarded_index()) {
            let Source::Table { heap, table } = c.source else {
                return Err(c.diagnostic("missing indexed SRV table".into()));
            };
            let slots = self
                .indexed_bounds(heap, table, &c.access, c.required_slots, keep)
                .map_err(|e| c.diagnostic(e))?;
            let (start, end) = (slots.start, slots.end);
            // All rows sharing one directory have a common physical end.
            if let Some(r) = ranges.iter_mut().find(|r| r.end == end) {
                r.start = r.start.min(start);
            } else {
                ranges.push(start..end);
            }
        }
        Ok(ranges)
    }

    // Called only after written_view has checked the class, bytes and live
    // generation. A raw address fallback cannot authorize an excluded row.
    pub(in crate::metal::native) fn written_cbv(
        &self,
        address: Option<usize>,
        slot: Slot,
    ) -> Result<bool, &'static str> {
        let Some(addr) = address else {
            return Ok(false);
        };
        Ok(LIVE_RESOURCE_HEAPS
            .with_read(|heaps| heaps.get(addr, slot.to_bytes()))
            .transpose()?
            .flatten()
            .is_some_and(|w| w.class == Class::Cbv && matches!(w.origin(), Origin::Address(_))))
    }

    pub(in crate::metal::native) fn written_view(
        &self,
        address: Option<usize>,
        access: &ResourceAccess,
        slot: Slot,
        indexed: &[Range<usize>],
    ) -> Result<Option<Generation>, &'static str> {
        let Some(addr) = address else { return Ok(None) };
        let covered = access.guarded_index() || indexed.iter().any(|r| r.contains(&addr));
        let (recorded, is_managed) = match LIVE_RESOURCE_HEAPS.with_read(|heaps| {
            let rec = heaps.get(addr, slot.to_bytes())?;
            let managed = rec.is_some() || (covered && heaps.contains(addr));
            Ok((rec, managed))
        }) {
            Some(Ok(v)) => v,
            Some(Err(e)) => return Err(e),
            None => (None, false),
        };
        let Some(w) = recorded else {
            // `Profile::Compat` omits per-slot provenance for non-3D texture
            // SRVs because it never builds table-indexed SRV directories and
            // live texture views carry unique deduplicated publications.
            // Recover that exact publication generation here so inactive-SRV,
            // view-LOD, exclusion, copy, and projection checks stay identical.
            let compat_srv = super::compat_relaxed_placements()
                && !access.guarded_index()
                && !access.guarded_heap()
                && access.class == Class::Srv;
            if compat_srv && slot != Slot::NULL && slot.gpu_va == 0 && slot.texture_view_id != 0 {
                if let Ok(p) = self.publication((Class::Srv, slot), None, "") {
                    if matches!(
                        p.fact,
                        Fact::View(Ok(View::Texture { ty, .. }))
                            if ty != objc2_metal::MTLTextureType::Type3D
                    ) {
                        return Ok(Some(p.generation));
                    }
                }
            }
            // An ordinary reader has no conditional GPU check. A hole
            // cannot become a null just because this reader uses full
            // admission. A raw heap can prove only non-null live views.
            let compat_untracked = super::compat_relaxed_placements()
                && !access.guarded_index()
                && !access.guarded_heap()
                && (access.class == Class::Cbv
                    || (access.class == Class::Srv
                        && matches!(
                            access.kind,
                            ResourceKind::Structured { stride } if stride != 0 && stride != 4
                        )));
            if covered && !compat_untracked && is_managed {
                return Err("missing write in checked SRV range");
            }
            if covered && !compat_untracked && slot == Slot::NULL {
                return Err("unproven null in checked SRV range");
            }
            return Ok(None);
        };
        if w.class != access.class {
            return Err("descriptor class disagrees with the recorded write");
        }
        match w.origin() {
            Origin::Null(null) => {
                if covered && access.class == Class::Srv {
                    match access.kind {
                        ResourceKind::Texture2d { .. } | ResourceKind::Texture3d { .. }
                            if !null.texture(access) =>
                        {
                            return Err("incompatible indexed texture null");
                        }
                        ResourceKind::Raw if !matches!(null, Null::Raw) => {
                            return Err("incompatible indexed raw null");
                        }
                        _ => {}
                    }
                }
                Ok(None)
            }
            Origin::View(generation) => {
                if matches!(
                    access.kind,
                    ResourceKind::AccelerationStructure | ResourceKind::ConstantBuffer { .. }
                ) {
                    return Err("expected an address descriptor");
                }
                Ok(Some(generation))
            }
            Origin::Address(generation) => {
                if !matches!(
                    access.kind,
                    ResourceKind::AccelerationStructure | ResourceKind::ConstantBuffer { .. }
                ) {
                    return Err("unexpected address descriptor");
                }
                if self.address_generation(slot.gpu_va) != Some(generation) {
                    return Err("descriptor backing allocation generation is no longer live");
                }
                Ok(None)
            }
        }
    }

    // Check *each destination*, even for repeated copies of a publication.
    // Only a positively identified compatible null can omit the generation.
    #[inline]
    fn indexed_write(
        access: &ResourceAccess,
        write: Result<(Write, Entry), &'static str>,
        last_texture_null: &mut Option<Null>,
    ) -> IndexedWrite {
        let (w, bytes) = write?;
        if w.class != Class::Srv {
            return Err("not an SRV");
        }
        // `written_checked` already verified `bytes` against live descriptor
        // memory atomically under each page lock. Never read holes.
        let slot = super::super::views::slot(bytes);
        match w.origin() {
            // Reuse only the format decision for this access. The origin
            // proves the description and the destination bytes matched above.
            Origin::Null(null)
                if slot == Slot::NULL
                    && access.guarded_texture
                    && (*last_texture_null == Some(null) || null.texture(access)) =>
            {
                *last_texture_null = Some(null);
                Ok(None)
            }
            Origin::Null(Null::Raw) if slot == Slot::NULL && access.guarded_raw => Ok(None),
            Origin::View(g) => Ok(Some((g, slot))),
            _ if access.guarded_texture => Err("not a texture view or compatible null"),
            _ => Err("not a raw buffer view or compatible null"),
        }
    }

    /// Under the admission read lock, the remaining proof is identical for
    /// every occurrence of this generation, these bytes and this policy.
    /// Defer pinning until after checking the operation's write aliases.
    pub(in crate::metal::native) fn indexed_view(
        &self,
        access: &ResourceAccess,
        generation: Generation,
        slot: Slot,
        visible_chunks: usize,
        policy: crate::metal::native::packed_filter::Policy,
    ) -> IndexedRead<'_> {
        let generation = Some(generation);
        let p = self.publication((Class::Srv, slot), generation, "no live SRV publication")?;
        if p.owner.released() {
            return Err("D3D owner was released before submission");
        }
        if access.guarded_texture {
            return texture::read(access, slot, p, visible_chunks, policy);
        }
        access
            .check_descriptor(&slot)
            .map_err(|_| "invalid raw buffer encoding")?;
        match &p.fact {
            // The compiler proves ordinary DWORD loads only. A four-byte
            // structured SRV has the same checked address, byte extent and
            // identity mapping. Keep the shader's byte offsets and bounds.
            Fact::View(Ok(View::Raw | View::Structured(4))) => {}
            Fact::View(Err(e)) => return Err(e),
            _ => return Err("incompatible live view for indexed raw loads"),
        }
        self.view_buffer(&p.owner, generation, slot.gpu_va, slot.metadata, Class::Srv)
            .map_err(|_| "invalid live SRV backing, range or resource flags")?;
        Ok(Read::Raw(&p.owner, slot))
    }

    // These bounds determine directory storage and which ordinary slots
    // also need provenance. They never grant access to the interval.
    fn indexed_bounds(
        &self,
        bound: BoundHeap,
        table: u64,
        access: &ResourceAccess,
        required: u32,
        keep: &mut Pins,
    ) -> Result<Range<usize>, String> {
        if access.guarded_heap() {
            let heap = self.bound_heap(bound, heap_kind::CBV_SRV_UAV)?;
            if table != bound.base || required != 0 || heap.count == 0 {
                return Err("invalid direct directory extent".into());
            }
            heap.owner.pin(keep)?;
            if !LIVE_RESOURCE_HEAPS
                .with_read(|heaps| heaps.contains(heap.cpu))
                .unwrap_or(false)
            {
                return Err("direct directory requires a managed heap".into());
            }
            let end = (heap.count as usize)
                .checked_mul(STRIDE)
                .and_then(|bytes| heap.cpu.checked_add(bytes))
                .ok_or("direct heap extent overflow")?;
            return Ok(heap.cpu..end);
        }
        let (base, indices) = self.slot_range(bound, table, access, required, keep)?;
        Ok(base + indices.start as usize * STRIDE..base + indices.end as usize * STRIDE)
    }

    /// Only a managed heap can supply the per-slot proof. None requires
    /// ordinary admission of the complete interval, including holes.
    pub(in crate::metal::native) fn indexed_range(
        &self,
        bound: BoundHeap,
        table: u64,
        access: &ResourceAccess,
        keep: &mut Pins,
    ) -> Result<Option<IndexedRange>, String> {
        let range = self.indexed_bounds(bound, table, access, 0, keep)?;
        Ok(LIVE_RESOURCE_HEAPS
            .with_read(|heaps| heaps.contains(range.start))
            .unwrap_or(false)
            .then_some(IndexedRange(range)))
    }

    // A direct heap can contain unrelated, volatile descriptors of every
    // class. Filter the sparse write log using only immutable facts under
    // the registry lock. Read destination bytes only for volume candidates.
    // Missing, failed, retired and unrelated publications stay holes.
    fn volume_candidate(&self, write: Result<(Write, Entry), &'static str>) -> bool {
        let Ok((w, bytes)) = write else {
            return false;
        };
        if w.class != Class::Srv {
            return false;
        }
        let origin = w.origin();
        match origin {
            Origin::Null(Null::Texture3d(_)) => true,
            Origin::View(generation) => {
                let key = (Class::Srv, super::super::views::slot(bytes));
                self.publication(key, Some(generation), "missing volume")
                    .is_ok_and(|p| {
                        matches!(
                            p.fact,
                            Fact::View(Ok(View::Texture {
                                ty: objc2_metal::MTLTextureType::Type3D,
                                ..
                            }))
                        )
                    })
            }
            _ => false,
        }
    }

    pub(in crate::metal::native) fn indexed_writes<'a>(
        &'a self,
        range: &IndexedRange,
        access: &'a ResourceAccess,
    ) -> impl Iterator<Item = (u32, IndexedWrite)> + 'a {
        let start = range.0.start;
        let mut last_texture_null = None;
        // Safety: `IndexedRange` is validated against a pinned live heap held
        // under `LIVE.read()`.
        LIVE_RESOURCE_HEAPS
            .with_read(|heaps| unsafe { heaps.written_checked(start, range.0.end) })
            .unwrap_or_default()
            .into_iter()
            .filter(move |&(_, w)| !access.guarded_heap() || self.volume_candidate(w))
            .map(move |(addr, w)| {
                let index = ((addr - start) / STRIDE) as u32;
                (index, Self::indexed_write(access, w, &mut last_texture_null))
            })
    }

    // Only a hint for selecting private copies under the submission lock.
    // Leave pinning, diagnostics and acceptance to the original admission
    // of the slot. Indexed admission retains denied entries as GPU faults.
    pub(in crate::metal::native) fn half_metadata(
        &self,
        slot: Slot,
        exact: Option<Generation>,
    ) -> Option<u64> {
        let p = self
            .publication((Class::Srv, slot), exact, "missing view")
            .ok()?;
        match &p.fact {
            Fact::View(Ok(View::Texture { half_metadata, .. })) if *half_metadata != 0 => {
                Some(*half_metadata)
            }
            _ => None,
        }
    }

    pub(in crate::metal::native) fn indexed_half(
        &self,
        range: &IndexedRange,
        access: &ResourceAccess,
    ) -> bool {
        self.indexed_writes(range, access).any(|(_, write)| {
            let Ok(Some((generation, slot))) = write else {
                return false;
            };
            self.half_metadata(slot, Some(generation)).is_some()
        })
    }
}

/// Create a CPU staging or shader-visible resource heap. Populate it with
/// this module's writers and copies. Use DescriptorHeap::new for raw writes.
pub fn new(count: u32, visible: bool, label: &str) -> Result<DescriptorHeap, String> {
    let h = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, count, visible, label)?;
    #[cfg(target_os = "macos")]
    if visible {
        crate::metal::dispatch_snapshot::slots::fresh_heap(h.cpu_base, count as usize);
    }
    if enabled() {
        let _ = registry();
        LIVE_RESOURCE_HEAPS.register_with(
            h.cpu_base,
            count as usize,
            visible,
            super::trust_managed_bytes(),
        );
    }
    Ok(h)
}

// Raw range notifications must invalidate even a byte-identical overwrite.
// Normal tracked writes publish the barrier stripes without erasing the tag.
pub(in crate::metal) fn invalidate(addr: usize, bytes: usize) {
    if bytes != 0 {
        let _ = LIVE_RESOURCE_HEAPS.with_read(|heaps| heaps.invalidate(addr, bytes));
        let _ = LIVE_SAMPLER_HEAPS.with_read(|heaps| heaps.invalidate(addr, bytes));
    }
}

struct ClearSlot<'a> {
    owner: &'a Arc<Resident>,
    desc: Option<[u8; 40]>,
    whole_image: bool,
}

impl Registry {
    fn clear_slot(&self, addr: usize) -> Option<ClearSlot<'_>> {
        let (w, bytes) = LIVE_RESOURCE_HEAPS
            .with_read(|heaps| heaps.recorded(addr))?
            .ok()??;
        let Origin::View(id) = w.origin() else {
            return None;
        };
        // The registered heap cannot retire while this lock is held.
        let slot = unsafe { (addr as *const Slot).read_unaligned() };
        if w.class != Class::Uav || bytes != slot.to_bytes() {
            return None;
        }
        let p = self
            .publication((Class::Uav, slot), Some(id), "missing UAV")
            .ok()?;
        if p.owner.released() || matches!(&p.fact, super::Fact::Counter(c) if c.counter.released())
        {
            return None;
        }
        Some(ClearSlot {
            owner: &p.owner,
            desc: resolve_uav_desc(w.uav),
            whole_image: matches!(
                &p.fact,
                Fact::View(Ok(View::Texture {
                    whole_image: Some(_),
                    depth: false,
                    ..
                }))
            ),
        })
    }
}

pub(in crate::metal) fn clear(addr: usize, r: &Resource) -> Option<UavClearLookup> {
    let live = live_cell().get()?.read().unwrap();
    if !LIVE_RESOURCE_HEAPS
        .with_read(|heaps| heaps.contains(addr))
        .unwrap_or(false)
    {
        return None;
    }
    let lookup = || {
        let slot = live.clear_slot(addr)?;
        Arc::ptr_eq(slot.owner, &r.native.as_ref()?.owner)
            .then_some(UavClearLookup::Found(slot.desc))
    };
    Some(lookup().unwrap_or(UavClearLookup::MissingBufferView))
}

/// Resolve the CPU view on the caller's thread, before it can be reused.
/// Only a tracked staging view can establish a prior write. Recheck its
/// shader-visible counterpart at Execute. Ordinary clear encoding keeps
/// the original descriptor resolution, including for unmanaged callers.
/// See [ClearUnorderedAccessViewUint](https://learn.microsoft.com/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-clearunorderedaccessviewuint).
#[derive(Clone, Copy)]
pub struct ResolvedClear {
    pub(in crate::metal) desc: Option<[u8; 40]>,
    source: Option<(Generation, u64)>,
}

impl ResolvedClear {
    pub(in crate::metal) fn paired(&self) -> bool {
        self.source.is_some()
    }

    pub fn capture(cpu: usize, gpu: u64, r: &Resource, what: &str) -> Option<Self> {
        if let Some(live) = live_cell().get() {
            let live = live.read().unwrap();
            if LIVE_RESOURCE_HEAPS
                .with_read(|heaps| heaps.contains(cpu))
                .unwrap_or(false)
            {
                let slot = live.clear_slot(cpu)?;
                if !Arc::ptr_eq(slot.owner, &r.native.as_ref()?.owner) {
                    return None;
                }
                let source = (gpu != 0
                    && slot.whole_image
                    && slot.owner.history.is_some()
                    && !live.heaps.values().any(|h| {
                        cpu.checked_sub(h.cpu)
                            .is_some_and(|d| d < h.count as usize * STRIDE)
                    }))
                .then_some((slot.owner.generation, gpu));
                return Some(Self {
                    desc: slot.desc,
                    source,
                });
            }
        }
        match descriptor::resolve_uav_for_clear(cpu, r, what) {
            UavClearLookup::Found(desc) => Some(Self { desc, source: None }),
            UavClearLookup::MissingBufferView => None,
        }
    }

    pub(super) fn matches(&self, live: &Registry, bound: BoundHeap, owner: &Arc<Resident>) -> bool {
        let Some((generation, gpu)) = self.source else {
            return false;
        };
        let Ok(h) = live.bound_heap(bound, heap_kind::CBV_SRV_UAV) else {
            return false;
        };
        let Some(offset) = gpu.checked_sub(bound.base) else {
            return false;
        };
        if owner.generation != generation
            || offset % STRIDE as u64 != 0
            || offset / STRIDE as u64 >= u64::from(h.count)
        {
            return false;
        }
        // For this single-mip, one-slice typed owner there is one exact
        // whole UAV. Unused union bytes and an omitted default description
        // need not have the same representation on the two handles.
        live.clear_slot(h.cpu + offset as usize)
            .is_some_and(|slot| slot.whole_image && Arc::ptr_eq(slot.owner, owner))
    }
}

// Null descriptors otherwise lose their D3D type in the 24-byte ABI.
// Preserve a positive byte-load compatibility proof through every tracked
// copy. A null has no extent, including a zero-element structured null.
fn raw_null(d: &[u8; 40]) -> bool {
    let word = |i: usize| u32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap());
    let (format, dimension, mapping) = (word(0), word(1), word(2));
    let (stride, flags) = (word(7), word(8));
    // D3D12_BUFFER_SRV with identity mapping. Match either R32_TYPELESS
    // with the RAW flag or UNKNOWN with a single DWORD per element.
    dimension == 1
        && matches!(mapping, 0 | 0x1688)
        && matches!((format, stride, flags), (39, 0, 1) | (0, 4, 0))
}

#[inline(always)]
fn publish_known(dst: usize, byte_len: usize, known_visible: Option<bool>) {
    match known_visible {
        Some(true) => descriptor::publish_shader_visible_range(dst, byte_len),
        Some(false) => descriptor::publish_global_if_intra_safe(),
        None => descriptor::publish_desc_heap_range(dst, byte_len),
    }
}

unsafe fn store(
    dst: usize,
    class: Class,
    encoded: Option<Encoded>,
    address_or_null: bool,
    desc: Option<&[u8; 40]>,
) -> bool {
    let bytes = encoded.map_or([0; STRIDE], |e| e.bytes);
    let uav_id = if class == Class::Uav && encoded.is_some() {
        intern_uav_desc(desc)
    } else {
        0
    };
    // Resolve any `LIVE` address generation before entering `LIVE_RESOURCE_HEAPS`
    // so lock order strictly matches `unregister_heap` (`LIVE` -> `LIVE_RESOURCE_HEAPS`).
    let addr_gen = encoded
        .filter(|_| address_or_null && bytes != [0; STRIDE])
        .map(|e| {
            live_cell()
                .get()
                .and_then(|l| l.read().unwrap().address_generation(e.gpu_va()))
        });
    let visible = if let Some(v) = LIVE_RESOURCE_HEAPS.with_read(|heaps| unsafe {
        heaps.write_and_put(dst, bytes, || {
            let origin = match encoded {
                None => Err("descriptor creation failed"),
                Some(_) if address_or_null && bytes == [0; STRIDE] => {
                    Ok(Origin::Null(Null::from_desc(class, desc)))
                }
                Some(_) if address_or_null => addr_gen
                    .flatten()
                    .map(Origin::Address)
                    .ok_or("no unique live backing at descriptor creation"),
                Some(_) if bytes == [0; STRIDE] => Err("non-null resource encoded an empty view"),
                Some(e) => e
                    .view
                    .map(Origin::View)
                    .ok_or("missing native view registration at descriptor creation"),
            };
            origin.map(|origin| Write::new(class, uav_id, origin))
        })
    }) {
        v
    } else {
        unsafe { (dst as *mut Entry).write_unaligned(bytes) };
        None
    };
    publish_known(dst, STRIDE, visible);
    visible.is_some()
}

// The isolated dispatch replayer has already re-encoded the captured D3D
// view on its new resources and checked every relocated byte. Keep that
// exact result through timing switches in an otherwise reference process.
// The caller owns a private live slot with no outstanding GPU access.
#[cfg(target_os = "macos")]
pub(in crate::metal) unsafe fn write_recreated(
    dst: usize,
    class: Class,
    entry: Encoded,
) -> Result<(), String> {
    if !unsafe { store(dst, class, Some(entry), class == Class::Cbv, None) } {
        return Err("native replay requires a tracked resource heap".into());
    }
    Ok(())
}

/// Write a CBV. None writes a null descriptor.
///
/// # Safety
/// The destination must be a live, exclusively writable resource slot.
#[inline]
pub unsafe fn write_cbv(dst: usize, desc: Option<(u64, u32)>) {
    let bytes = desc.map_or([0; STRIDE], |(va, size)| views::cbv_entry(va, size));
    if super::compat_relaxed_placements() {
        let visible = match LIVE_RESOURCE_HEAPS.with_read_hints(|heaps, hints| unsafe {
            heaps.write_and_clear_cached(dst, bytes, &hints.res_write)
        }) {
            Some(v) => v,
            None => {
                unsafe { (dst as *mut Entry).write_unaligned(bytes) };
                None
            }
        };
        publish_known(dst, STRIDE, visible);
    } else {
        unsafe { store(dst, Class::Cbv, Some(Encoded::plain(bytes)), true, None) };
    }
    #[cfg(target_os = "macos")]
    crate::metal::dispatch_snapshot::slots::cbv(dst, &bytes);
}

#[inline]
fn compat_needs_srv_tracking(r: Option<&Resource>, desc: Option<&[u8; 40]>) -> bool {
    let Some(res) = r else {
        return true;
    };
    let Some(d) = desc else {
        return res.desc.Dimension == crate::types::dim::TEXTURE3D
            || res.desc.Dimension == crate::types::dim::BUFFER;
    };
    let word = |i: usize| u32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap());
    match word(1) {
        // D3D12_SRV_DIMENSION_BUFFER: keep raw, typed (stride == 0), and
        // 4-byte structured buffers tracked to disambiguate overlapping raw
        // and structured publications and cover indexed raw paths.
        1 => {
            let stride = word(7);
            let flags = word(8);
            (flags & 1) != 0 || stride == 0 || stride == 4
        }
        // D3D12_SRV_DIMENSION_TEXTURE1D..=2DMSARRAY, CUBE, CUBEARRAY:
        // `Profile::Compat` never emits table-indexed SRV directories, and
        // non-null texture views carry unique deduplicated publications.
        2..=7 | 9 | 10 => false,
        // Keep Texture3D (8, direct-heap guarded volume directories) and
        // unknown/RTAS (11) tracked.
        _ => true,
    }
}

unsafe fn write_view(
    dst: usize,
    r: Option<&Resource>,
    uav: bool,
    desc: Option<&[u8; 40]>,
    encoded: Result<Encoded, String>,
) -> Result<(), String> {
    let class = if uav { Class::Uav } else { Class::Srv };
    let entry = encoded.as_ref().ok().copied();
    let skip_compat = !uav
        && super::compat_relaxed_placements()
        && !compat_needs_srv_tracking(r, desc);
    let tracked = if skip_compat {
        if let Some(e) = entry.filter(|e| e.bytes != [0; STRIDE] && e.view.is_some()) {
            let visible = match LIVE_RESOURCE_HEAPS.with_read_hints(|heaps, hints| unsafe {
                heaps.write_and_clear_cached(dst, e.bytes, &hints.res_write)
            }) {
                Some(v) => v,
                None => {
                    unsafe { (dst as *mut Entry).write_unaligned(e.bytes) };
                    None
                }
            };
            publish_known(dst, STRIDE, visible);
            true
        } else {
            unsafe { store(dst, class, entry, r.is_none(), desc) }
        }
    } else {
        unsafe { store(dst, class, entry, r.is_none(), desc) }
    };
    // Only legacy heaps need the old pointer-based clear fallback. Never
    // leave a managed heap's pointer in that map after its storage is freed.
    if uav && !tracked {
        if entry.is_some() {
            descriptor::record_uav(dst, r, desc);
        } else {
            descriptor::record_uav(dst, None, None);
        }
    }
    #[cfg(target_os = "macos")]
    crate::metal::dispatch_snapshot::slots::view(
        dst,
        r,
        uav,
        desc,
        entry.as_ref().map(|e| &e.bytes),
    );
    encoded.map(|_| ())
}

/// Write an SRV. A failed creation writes the compatibility null bytes but
/// remains a failed write for native admission.
///
/// # Safety
/// The destination must be a live, exclusively writable resource slot.
/// Encoding registers the resource address for barrier tracking. Keep
/// the resource at a stable address while bindings can refer to it.
pub unsafe fn write_srv(
    dst: usize,
    r: Option<&Resource>,
    desc: Option<&[u8; 40]>,
) -> Result<(), String> {
    unsafe { write_view(dst, r, false, desc, views::encode_srv(r, desc)) }
}

/// Write a UAV, optionally with a counter. Failure behaves as in write_srv.
///
/// # Safety
/// The destination must be a live, exclusively writable resource slot.
/// The same address lifetime as for [write_srv] applies to the resource
/// and to the counter, if present.
pub unsafe fn write_uav(
    dst: usize,
    r: Option<&Resource>,
    counter: Option<(&Resource, u64)>,
    desc: Option<&[u8; 40]>,
) -> Result<(), String> {
    unsafe { write_view(dst, r, true, desc, views::encode_uav(r, counter, desc)) }
}

/// Replace a descriptor whose COM resource or counter could not be resolved.
///
/// # Safety
/// The destination must be a live, exclusively writable resource slot.
pub unsafe fn failed_view(dst: usize, uav: bool) {
    let _ = unsafe { write_view(dst, None, uav, None, Err("foreign resource".into())) };
}

/// Holds the native registry read lock once across a scatter/gather
/// `CopyDescriptors` batch instead of re-acquiring it per range, and flushes
/// touched shader-visible descriptor stripes once on drop.
pub struct CopyBatch<'a> {
    heaps: Option<ReadGuard<'a>>,
    hints: Cell<CopyHints>,
    stripe_mask: Cell<u64>,
    layout_dirty: Cell<bool>,
    any_copy: Cell<bool>,
}

#[inline]
pub fn begin_copy() -> CopyBatch<'static> {
    CopyBatch {
        heaps: LIVE_RESOURCE_HEAPS.read(),
        hints: Cell::new(CopyHints::new()),
        stripe_mask: Cell::new(0),
        layout_dirty: Cell::new(false),
        any_copy: Cell::new(false),
    }
}

impl Drop for CopyBatch<'_> {
    #[inline]
    fn drop(&mut self) {
        self.heaps = None;
        descriptor::flush_desc_stripes(
            self.stripe_mask.get(),
            self.layout_dirty.get(),
            self.any_copy.get(),
        );
    }
}

impl CopyBatch<'_> {
    /// # Safety
    /// Same contract as [`copy`].
    #[inline(always)]
    pub unsafe fn copy(&self, dst: usize, src: usize, count: usize) {
        if count == 0 || dst == src {
            return;
        }
        let visible = if let Some(heaps) = &self.heaps {
            unsafe { heaps.copy_cached(dst, src, count, &self.hints) }
        } else {
            if count == 1 {
                let words = unsafe { (src as *const [u64; 3]).read_unaligned() };
                unsafe { (dst as *mut [u64; 3]).write_unaligned(words) };
            } else {
                unsafe { std::ptr::copy(src as *const Entry, dst as *mut Entry, count) };
            }
            None
        };
        #[cfg(target_os = "macos")]
        crate::metal::dispatch_snapshot::slots::copy(dst, src, count);
        self.any_copy.set(true);
        let mut mask = self.stripe_mask.get();
        let mut all = self.layout_dirty.get();
        descriptor::accum_desc_heap_range(dst, count * STRIDE, visible, &mut mask, &mut all);
        self.stripe_mask.set(mask);
        self.layout_dirty.set(all);
    }
}

/// Copy resource descriptors, including their original success or failure.
///
/// # Safety
/// Both ranges must contain count live resource slots. The source must be
/// readable and the destination exclusively writable. They may overlap.
#[inline(always)]
pub unsafe fn copy(dst: usize, src: usize, count: usize) {
    if count == 0 || dst == src {
        return;
    }
    let visible = match unsafe { LIVE_RESOURCE_HEAPS.copy_direct::<true>(dst, src, count) } {
        Some(v) => v,
        None => {
            if count == 1 {
                let words = unsafe { (src as *const [u64; 3]).read_unaligned() };
                unsafe { (dst as *mut [u64; 3]).write_unaligned(words) };
            } else {
                unsafe { std::ptr::copy(src as *const Entry, dst as *mut Entry, count) };
            }
            None
        }
    };
    #[cfg(target_os = "macos")]
    crate::metal::dispatch_snapshot::slots::copy(dst, src, count);
    publish_known(dst, count * STRIDE, visible);
}

#[cfg(feature = "experimental-indexed-suffixes")]
#[test]
fn only_aligned_strict_suffixes_of_the_same_physical_interval() {
    let n = 131;
    let at = 3;
    let end = at + n * STRIDE;
    let full = IndexedRange(at..end);
    for skip in 1..n {
        let cut = at + skip * STRIDE;
        assert_eq!(
            full.suffix_offset(&IndexedRange(cut..end)),
            Some(skip as u32)
        );
        assert_eq!(full.suffix_offset(&IndexedRange(cut + 1..end)), None);
        assert_eq!(full.suffix_offset(&IndexedRange(cut..end + STRIDE)), None);
        assert_eq!(IndexedRange(cut..end).suffix_offset(&full), None);
    }
    assert_eq!(full.suffix_offset(&full), None);
    assert_eq!(full.suffix_offset(&IndexedRange(end..end)), None);
}
