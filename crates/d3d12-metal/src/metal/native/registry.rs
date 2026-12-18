//! Only native-capable processes need the additional creation facts. The ordinary
//! barrier registry stores movable resource identity keys, which cannot be
//! dereferenced to acquire ownership at submit time.
// Keep access to the private registry and pins scoped to this module.
#[path = "ray.rs"]
mod ray;
mod activity;
mod color;
mod counters;
mod depth_reuse;
pub(in crate::metal) mod draw_copy;
mod depth_history;
mod depth_order;
mod depth;
mod handoff;
mod invalidation;
mod placement;
mod projections;
mod publications;
mod resize;
pub(in crate::metal) mod render_load;
pub mod resource_heap;
pub mod sampler_heap;
mod slot_writes;
pub(in crate::metal) use counters::note_counter;
pub(in crate::metal) use depth_reuse::DepthHandoff;
pub(super) use depth_reuse::DepthOrder;
pub(super) use depth_history::DepthPlan;
pub(super) use placement::{IndexedBlock, IndexedPlacements};
pub(in crate::metal) use color::{ColorClear, FragmentPipeline};
pub(super) use handoff::Image;
pub(in crate::metal) use invalidation::{ClearWrite, ConfirmedWrites};
pub(in crate::metal) use publications::Generation;
use publications::{Fact, Publications};
pub(super) use ray::admit_rays;
use super::views::View;
use activity::{Activity, Range};
use crate::metal::{
    descriptor::{heap_kind, DescriptorHeap},
    device,
    resource::{MtlBuffer, MtlTexture, Resource, U64MixHasher},
    view_pool::{self, PoolSlot},
};
use crate::types::resource_flags;
use dxil_metal::{
    runtime::DescriptorTableEntry as Slot, CompilerPolicy, DescriptorRangeType as Class,
};
use objc2::{rc::Retained, runtime::ProtocolObject, Message};
use objc2_metal::{MTLAllocation, MTLBuffer, MTLTextureUsage};
use std::{
    collections::{BTreeMap, HashMap},
    hash::BuildHasherDefault,
    sync::{
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
        Arc, Mutex, OnceLock, RwLock, RwLockReadGuard, Weak,
    },
};

// Cache-only players may inherit the compiler from their sealed namespace.
// Do not initialize ShaderPipeline (and potentially a converter) to track resources.
pub(in crate::metal) fn enabled() -> bool {
    // A private offline candidate can run alongside an MSC reference in
    // the same process. Its resources live entirely on the replay scope.
    #[cfg(target_os = "macos")]
    if crate::metal::dispatch_snapshot::registering_native_replay() {
        return true;
    }
    static REQUESTED: OnceLock<bool> = OnceLock::new();
    *REQUESTED.get_or_init(|| {
        CompilerPolicy::from_env().is_ok_and(|p| p != CompilerPolicy::Msc)
            || crate::metal::env_canonical_or_alias(
                "PORT_SHADER_FINGERPRINT",
                "AW2_SHADER_FINGERPRINT",
            )
            .is_some_and(|s| CompilerPolicy::from_namespace(s.trim()).is_some())
    }) || dxil_metal::precompiled::active()
        .is_some_and(|b| CompilerPolicy::from_namespace(&b.namespace).is_some())
}

/// Only a strictly native heap can carry extra sampler words. A mixed
/// process must preserve the MSC layout for every mutable slot. Private
/// replay owns its heaps and explicitly restores MSC bytes between variants.
pub(in crate::metal) fn native_sampler_layout() -> bool {
    #[cfg(target_os = "macos")]
    if crate::metal::dispatch_snapshot::registering_native_replay() {
        return true;
    }
    native_policy()
}

fn native_policy() -> bool {
    if let Some(bundle) = dxil_metal::precompiled::active() {
        return bundle.policy() == CompilerPolicy::Native;
    }
    static NATIVE: OnceLock<bool> = OnceLock::new();
    *NATIVE.get_or_init(|| {
        if std::env::var_os("PORT_SHADER_COMPILER").is_some() {
            return CompilerPolicy::from_env().ok() == Some(CompilerPolicy::Native);
        }
        // Only cache-only players inherit a policy from a loose fingerprint.
        // An ordinary build may still compile MSC with that variable present.
        if !cfg!(target_os = "ios")
            && dxil_metal::BackendKind::from_env() != Some(dxil_metal::BackendKind::CacheOnly)
        {
            return false;
        }
        crate::metal::env_canonical_or_alias("PORT_SHADER_FINGERPRINT", "AW2_SHADER_FINGERPRINT")
            .and_then(|s| CompilerPolicy::from_namespace(s.trim())) == Some(CompilerPolicy::Native)
    })
}

#[inline]
const fn relaxed_placements_for(
    mode: super::policy::AdmissionMode,
    profile: dxil_metal::native_dxil::Profile,
) -> bool {
    !matches!(mode, super::policy::AdmissionMode::Strict)
        && matches!(profile, dxil_metal::native_dxil::Profile::Compat)
}

#[repr(align(128))]
struct AlignedAtomicU8(AtomicU8);

// Cache-line isolated from `LIVE` so registry locking on other threads never
// invalidates the hot `write_cbv` / `copy` compat-mode check.
static RELAXED_PLACEMENTS: AlignedAtomicU8 = AlignedAtomicU8(AtomicU8::new(0));

#[cold]
#[inline(never)]
fn init_compat_relaxed_placements() -> bool {
    let profile = dxil_metal::native_dxil::Profile::from_env()
        .unwrap_or(dxil_metal::native_dxil::Profile::Strict);
    let on = relaxed_placements_for(super::policy::AdmissionMode::active(), profile);
    RELAXED_PLACEMENTS
        .0
        .store(if on { 2 } else { 1 }, Ordering::Relaxed);
    on
}

/// True when `Profile::Compat` runs with dynamic/off admission so placed-
/// resource aliasing follows the MSC Metal 4 barrier path instead of strict
/// per-submission D3D12 aliasing-barrier and depth-history tracking.
/// `Profile::Strict` (the default), `Profile::DebugFaults`, and
/// `PORT_NATIVE_ADMISSION=strict` always return `false`.
#[inline(always)]
pub(in crate::metal) fn compat_relaxed_placements() -> bool {
    match RELAXED_PLACEMENTS.0.load(Ordering::Relaxed) {
        2 => true,
        1 => false,
        _ => init_compat_relaxed_placements(),
    }
}

pub(super) fn strict_native() -> bool {
    native_policy() && !compat_relaxed_placements()
}

#[inline]
pub(super) fn trust_managed_bytes() -> bool {
    #[cfg(target_os = "macos")]
    if crate::metal::dispatch_snapshot::registering_native_replay() {
        return false;
    }
    compat_relaxed_placements()
}

/// One lease for the backing allocation and all its views. The original
/// owner unregisters before destruction. A submitted batch may still need
/// the Metal IDs, pool slots and residency until its queue timeline passes.
pub(in crate::metal) struct Resident {
    generation: Generation,
    // Key of this exact allocation in Registry::buffers. Multiple placed
    // resources can share a base or enclose another buffer's entire VA.
    base: u64,
    // A final D3D Release can precede physical destruction by many
    // submissions. Deferred drops and replay keep the allocation alive for
    // old work. The registry lock orders this mark against new admissions.
    api_released: AtomicBool,
    allocation: Retained<ProtocolObject<dyn MTLAllocation>>,
    explicit: OnceLock<()>,
    flags: u32,
    placement: Option<placement::Placement>,
    submitted: AtomicBool,
    history: Option<Box<invalidation::History>>,
    transient_depth: OnceLock<Box<depth::Attachments>>,
    // Typed parent for a checked, submission-time whole depth copy. Its
    // lifetime is the registration's. History itself owns only weak IDs.
    depth_parent: Option<Retained<MtlTexture>>,
    published: Mutex<FastMap<u64, PublishedView>>,
    retired: OnceLock<(Vec<Retained<MtlTexture>>, Vec<PoolSlot>)>,
}

struct PublishedView {
    chunk: u32,
    source_id: u64,
    // A copy of a subview can require the source texture itself in the
    // residency set, even when its parent allocation is already resident.
    // The default view of the backing texture uses the existing membership.
    separate: bool,
    source: Retained<MtlTexture>,
    projections: Vec<projections::View>,
}

// Metal allocations and views may be retained/released on any thread. No
// mutable Metal state is accessed here. The device serializes residency edits.
unsafe impl Send for Resident {}
unsafe impl Sync for Resident {}

impl Drop for Resident {
    fn drop(&mut self) {
        if let Some((_, slots)) = self.retired.get_mut() {
            view_pool::retire_slots(std::mem::take(slots));
        }
        if let Some(d) = device() {
            for view in self.published.get_mut().unwrap().values() {
                if view.separate {
                    d.remove_resident(ProtocolObject::from_ref(&*view.source));
                }
            }
            if self.explicit.get().is_some() {
                d.remove_resident(&self.allocation);
            }
        }
    }
}

impl Resident {
    fn released(&self) -> bool {
        self.api_released.load(Ordering::Relaxed)
    }

    pub(super) fn pin(self: &Arc<Self>, keep: &mut Pins) -> Result<(), String> {
        self.bind(keep, true)
    }

    fn bind(self: &Arc<Self>, keep: &mut Pins, accesses_storage: bool) -> Result<(), String> {
        if self.released() {
            return Err("D3D owner was released before submission".into());
        }
        let id = Arc::as_ptr(self) as usize;
        // A lease alone says nothing about simultaneous or ordered accesses.
        if !compat_relaxed_placements() {
            if let Some(placement) = &self.placement {
                placement.check(id, keep, accesses_storage)?;
                if accesses_storage {
                    keep.depth.touch(placement.range(id));
                }
            }
        }
        keep.allocations
            .entry(id)
            .or_insert_with(|| self.clone());
        Ok(())
    }

    /// The caller has already matched every byte to a live view. Recover
    /// the implicit ID only for checking the Metal object whose default
    /// view was copied. Shader bytes and alias comparisons use the pool ID.
    fn source(&self, slot: Slot, keep: &Pins) -> Result<Slot, String> {
        self.visible_source(slot, keep.visible_chunks)
    }

    fn visible_source(&self, slot: Slot, visible_chunks: usize) -> Result<Slot, String> {
        if slot.texture_view_id == 0 {
            return Ok(slot);
        }
        let published = self.published.lock().unwrap();
        let view = published
            .get(&slot.texture_view_id)
            .ok_or("texture ID has no live native publication")?;
        if view.chunk as usize >= visible_chunks {
            return Err(format!(
                "texture view pool {} was created after recording began. \
                 Record the list again with the new view available",
                view.chunk
            ));
        }
        Ok(Slot {
            texture_view_id: view.source_id,
            ..slot
        })
    }
}

impl Pins {
    pub(super) fn pinned_generation(&self, owner: usize) -> Option<Generation> {
        self.allocations.get(&owner).map(|r| r.generation)
    }
}

#[derive(Default)]
pub(super) struct Pins {
    pub(super) copy_images: Vec<Arc<draw_copy::Image>>,
    copy_warning: Option<Box<draw_copy::Warning>>,
    dispatch: Option<placement::Spans>,
    activity: Activity,
    allocations: FastMap<usize, Arc<Resident>>,
    pub(super) visible_chunks: usize,
    pub(super) tables: super::tables::Published,
    pub(super) line_heaps: Vec<Arc<super::line::Heap>>,
    pub(super) roots: Vec<Arc<super::mip::Arguments>>,
    pub(super) inactive: Vec<Arc<super::inactive::Arguments>>,
    pub(super) image_arguments: Vec<Arc<super::handoff::Arguments>>,
    pub(super) tile_arguments: Vec<Arc<super::tiles::Arguments>>,
    pub(super) empty_arguments: Vec<Arc<super::empty::Arguments>>,
    pub(super) tile_warnings: Vec<(usize, Arc<OnceLock<super::tiles::Notice>>)>,
    pub(super) pair_notices: Vec<Arc<OnceLock<String>>>,
    pub(super) reports: Vec<Box<dyn super::guarded::Report>>,
    // A later operand or command list can still reject the entire batch.
    pub(super) handoff_warnings: Vec<String>,
    handoffs: handoff::Publication,
    resizes: Vec<resize::Resize>,
    loads: render_load::Pending,
    invalidations: invalidation::Pending,
    depth: depth_history::Contacts,
}
type Key = (Class, Slot);

struct HeapRecord {
    owner: Arc<Resident>,
    cpu: usize,
    kind: u32,
    count: u32,
}

// Capture identity at SetDescriptorHeaps without retaining the allocation.
// A replacement at the same GPU address cannot satisfy that binding, even
// if it appeared before the draw or dispatch was recorded.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::metal) struct BoundHeap {
    pub(in crate::metal) base: u64,
    generation: Option<Generation>,
}

impl BoundHeap {
    // Only the immutable allocation size. Never inspect volatile slots at Close.
    pub(super) fn resource_count(self) -> Option<u32> {
        let live = registry().read().unwrap();
        Some(live.bound_heap(self, heap_kind::CBV_SRV_UAV).ok()?.count)
    }

    /// Read one 24-byte descriptor entry at `gpu_va` using an already-held
    /// shared registry guard. Callers must only invoke this for D3D12
    /// non-volatile descriptors (`DESCRIPTORS_VOLATILE == 0`).
    #[inline]
    pub(super) fn read_entry_in(self, live: &Registry, kind: u32, gpu_va: u64) -> Option<Slot> {
        let heap = live.bound_heap(self, kind).ok()?;
        if heap.owner.released() {
            return None;
        }
        let stride = size_of::<Slot>() as u64;
        let offset = gpu_va.checked_sub(self.base)?;
        if offset % stride != 0 {
            return None;
        }
        let index = offset / stride;
        if index >= u64::from(heap.count) {
            return None;
        }
        let ptr = (heap.cpu + offset as usize) as *const Slot;
        Some(unsafe { ptr.read_unaligned() })
    }
}

/// Acquire a shared read guard on the live registry if initialized.
#[inline]
pub(super) fn live_read() -> Option<RwLockReadGuard<'static, Registry>> {
    live_cell().get().map(|l| l.read().unwrap())
}

pub(in crate::metal) fn bound_heaps(bases: [u64; 2]) -> [BoundHeap; 2] {
    let live = live_read();
    match live.as_deref() {
        Some(r) => r.bound_heaps(bases),
        None => bases.map(|base| BoundHeap { base, generation: None }),
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<U64MixHasher>>;

#[derive(Default)]
pub(super) struct Registry {
    heaps: FastMap<u64, HeapRecord>,
    // One weak generation per eligible placed image, even before any
    // view is published. The heap tracker owns the matching alias flag.
    placed_images: FastMap<usize, RecordedResource>,
    buffers: BTreeMap<u64, Vec<(u64, Arc<Resident>)>>,
    // Bounds the backwards search for a larger enclosing placed buffer.
    // A high-water mark also works after its original owner retires.
    longest_placed_buffer: u64,
    views: FastMap<Key, Publications>,
    pub(super) samplers: FastMap<Slot, Result<super::views::SamplerFact, &'static str>>,
    // views::sampler_state retains every state for the life of the process.
    // This append-only map assigns each opaque Metal ID its first publication
    // ordinal, independent of guest slot writes and descriptor descriptions.
    sampler_ids: FastMap<u64, usize>,
}

impl Registry {
    #[inline]
    pub(super) fn bound_heaps(&self, bases: [u64; 2]) -> [BoundHeap; 2] {
        bases.map(|base| BoundHeap {
            base,
            generation: self.heaps.get(&base).map(|h| h.owner.generation),
        })
    }

    /// True when `va` uniquely identifies a live non-aliasing buffer containing
    /// at least `bytes` bytes starting at `va`.
    #[inline]
    pub(super) fn buffer_covers_va(&self, va: u64, bytes: u64) -> bool {
        let Ok((start, len, owner)) = self.unique_buffer(va) else {
            return false;
        };
        !owner.released() && va >= start && len.saturating_sub(va - start) >= bytes
    }

    #[inline]
    pub(super) fn has_sampler_id(&self, id: u64) -> bool {
        self.sampler_ids.contains_key(&id)
    }

    #[inline]
    pub(super) fn sampler_id_count(&self) -> usize {
        self.sampler_ids.len()
    }

    pub(super) fn publish_sampler_id(&mut self, id: u64) {
        let next = self.sampler_ids.len();
        self.sampler_ids.entry(id).or_insert(next);
    }

    pub(super) fn check_sampler_id(&self, id: u64, count: usize) -> Result<(), String> {
        match self.sampler_ids.get(&id) {
            Some(&ordinal) if ordinal < count => Ok(()),
            Some(_) => Err(format!(
                "Metal sampler state first published after recording this operation (ID {id:#x}). \
                 Use an earlier state or record the command again"
            )),
            None => Err("unknown Metal sampler state".into()),
        }
    }
}

static PUBLISHED_SAMPLER_COUNT: AtomicUsize = AtomicUsize::new(0);

#[inline]
pub(super) fn note_sampler_published(count: usize) {
    PUBLISHED_SAMPLER_COUNT.store(count, Ordering::Release);
}

// Snapshot before encoding each operation. An indirect sampler ID first
// created later can silently select a different filter on already encoded
// work. MTLSamplerState is not an allocation we can add to a residency set.
#[inline]
pub(super) fn published_sampler_count() -> usize {
    PUBLISHED_SAMPLER_COUNT.load(Ordering::Acquire)
}

#[test]
fn relaxed_placements_only_for_compat_without_strict_admission() {
    use super::policy::AdmissionMode as Mode;
    use dxil_metal::native_dxil::Profile;
    assert!(!relaxed_placements_for(Mode::Auto, Profile::Strict));
    assert!(!relaxed_placements_for(Mode::Off, Profile::Strict));
    assert!(!relaxed_placements_for(Mode::Auto, Profile::DebugFaults));
    assert!(!relaxed_placements_for(Mode::Strict, Profile::Compat));
    assert!(relaxed_placements_for(Mode::Auto, Profile::Compat));
    assert!(relaxed_placements_for(Mode::Compute, Profile::Compat));
    assert!(!relaxed_placements_for(Mode::Compute, Profile::Strict));
    assert!(relaxed_placements_for(Mode::Off, Profile::Compat));
}

#[test]
fn sampler_visibility_follows_first_publication_of_the_opaque_id() {
    let mut r = Registry::default();
    r.publish_sampler_id(90);
    let recorded = r.sampler_ids.len();
    r.publish_sampler_id(3);
    r.publish_sampler_id(90);
    assert!(r.check_sampler_id(90, recorded).is_ok());
    assert!(r.check_sampler_id(3, recorded).is_err());
    assert!(r.check_sampler_id(3, r.sampler_ids.len()).is_ok());
    assert!(r.check_sampler_id(4, usize::MAX).is_err());
}

#[repr(align(128))]
struct AlignedLive(OnceLock<RwLock<Registry>>);

static LIVE_CELL: AlignedLive = AlignedLive(OnceLock::new());
static LIVE_RESOURCE_HEAPS: slot_writes::SharedHeaps<resource_heap::Write> =
    slot_writes::SharedHeaps::new();
static LIVE_SAMPLER_HEAPS: slot_writes::SharedHeaps<super::views::SamplerFact> =
    slot_writes::SharedHeaps::new();

#[inline(always)]
pub(super) fn live_cell() -> &'static OnceLock<RwLock<Registry>> {
    &LIVE_CELL.0
}

pub(super) fn recording_views() -> bool {
    // An isolated replay can register its images and heaps in a temporary
    // scope, then record the timed command after leaving that scope.
    live_cell().get().is_some() || enabled()
}

pub(super) fn registry() -> &'static RwLock<Registry> {
    live_cell().get_or_init(Default::default)
}

pub(in crate::metal) fn register_heap(b: &MtlBuffer, kind: u32, count: u32) {
    if !enabled() {
        return;
    }
    let owner = Arc::new(Resident {
        submitted: AtomicBool::new(false),
        generation: Generation::new(),
        base: 0,
        api_released: AtomicBool::new(false),
        allocation: ProtocolObject::from_ref(b).retain(),
        explicit: OnceLock::from(()),
        history: None,
        depth_parent: None,
        flags: 0,
        placement: None,
        transient_depth: OnceLock::new(),
        published: Mutex::default(),
        retired: OnceLock::new(),
    });
    registry().write().unwrap().heaps.insert(
        b.gpuAddress(),
        HeapRecord {
            owner,
            cpu: b.contents().as_ptr() as usize,
            kind,
            count,
        },
    );
}

/// True if the native lease handles removal from the residency set.
pub(in crate::metal) fn unregister_heap(base: u64, cpu: usize) -> bool {
    // A registered heap may be released outside the scope that enabled
    // tracking. Its actual registration determines who owns residency.
    let Some(live) = live_cell().get() else { return false };
    let mut live = live.write().unwrap();
    // Retire CPU staging ranges too. Admission must never see a visible
    // heap after its slot history has been discarded.
    LIVE_RESOURCE_HEAPS.forget(cpu);
    LIVE_SAMPLER_HEAPS.forget(cpu);
    let heap = live.heaps.remove(&base);
    drop(live);
    heap.is_some()
}

const MAX_TEX_VIEW_MEMO: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::metal::native) struct TexViewKey {
    pub writable: bool,
    pub marked: bool,
    pub has_desc: bool,
    pub desc: [u8; 40],
    pub bytes: crate::metal::views::Entry,
    pub ty: usize,
    pub fmt: usize,
    pub mips: (u32, u32),
    pub slices: (u32, u32),
    pub swizzle: u32,
}

pub(in crate::metal) struct Registration {
    owner: Arc<Resident>,
    keys: Mutex<Vec<Key>>,
    tex_views: Mutex<Vec<(TexViewKey, Generation)>>,
    pub(super) creation_usage: MTLTextureUsage,
}

/// Captured from the actual resource during encoding, when the caller
/// guarantees it is alive. A command list is not itself a residency lease.
/// Never follow the recording-time D3D pointer at submission.
#[derive(Clone)]
pub(in crate::metal) struct RecordedResource(Weak<Resident>);

impl RecordedResource {
    pub(super) fn same_registration(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }

    pub(in crate::metal) fn capture(r: &Resource) -> Self {
        // Never turn a missing registration into a wildcard.
        r.native.as_ref().map_or_else(|| Self(Weak::new()), |n| n.recorded())
    }

    // The caller holds the registry read lock, excluding unregister.
    fn live(&self) -> Result<Arc<Resident>, String> {
        self.0.upgrade().filter(|r| r.retired.get().is_none() && !r.released())
            .ok_or_else(|| "recorded resource is no longer live".into())
    }

    pub(super) fn bind_attachment(
        &self,
        keep: &mut Pins,
        accesses_storage: bool,
    ) -> Result<usize, String> {
        let owner = self.live()?;
        owner.bind(keep, accesses_storage)?;
        Ok(Arc::as_ptr(&owner) as usize)
    }

    // Copies, clears and barrier endpoints identify the exact resource.
    // A barrier retains it without treating the endpoint as a GPU access.
    fn retain(&self, keep: &mut Pins) -> Result<Option<Range>, String> {
        let owner = self.live()?;
        let id = Arc::as_ptr(&owner) as usize;
        let r = owner.placement.as_ref().map(|p| p.range(id));
        keep.allocations.entry(id).or_insert(owner);
        Ok(r)
    }

    pub(super) fn access(&self, keep: &mut Pins) -> Result<(), String> {
        if let Some(r) = self.retain(keep)? {
            if !compat_relaxed_placements() {
                keep.activity.access(r)?;
                keep.depth.touch(r);
            }
        }
        Ok(())
    }
}

/// Capture the two D3D aliasing endpoints while the actual resources are
/// available. Each null is independently a wildcard. No recording-time
/// Resource pointer is followed by the command stream or at submission.
#[derive(Default)]
pub struct AliasingBarrier {
    before: Option<RecordedResource>,
    after: Option<RecordedResource>,
}

impl AliasingBarrier {
    /// A bridge that replays commands asynchronously needs to observe
    /// admission for a barrier-only list, even if no shader is selected.
    pub fn admission_enabled() -> bool {
        enabled() && !compat_relaxed_placements()
    }

    pub fn new(before: Option<&Resource>, after: Option<&Resource>) -> Self {
        Self {
            before: before.map(RecordedResource::capture),
            after: after.map(RecordedResource::capture),
        }
    }

    pub(super) fn admit(&self, keep: &mut Pins) -> Result<(), String> {
        let before = self.before.as_ref().map(|r| r.retain(keep)).transpose()?;
        let after = self.after.as_ref().map(|r| r.retain(keep)).transpose()?;
        for r in [before, after].into_iter().flatten().flatten() {
            keep.depth.named(r);
        }
        // A named committed resource aliases no placement. It must not
        // accidentally release another resource as a null endpoint would.
        if !matches!(before, Some(None)) && !matches!(after, Some(None)) {
            keep.activity.barrier(before.flatten(), after.flatten());
        } else if let Some(r) = before.flatten().or(after.flatten()) {
            keep.activity.forget_images(r);
        }
        Ok(())
    }
}

impl Resource {
    /// End native access at final D3D Release, before deferring the drop.
    /// Only the last API owner should call this. In-flight leases survive.
    pub fn retire_native_access(&self) {
        // A capture must observe the same end of ownership even if a
        // deferred drop keeps the backing and its Metal IDs alive.
        #[cfg(target_os = "macos")]
        crate::metal::dispatch_snapshot::forget_resource(self);
        if let Some(r) = &self.native {
            let mut live = registry().write().unwrap();
            r.owner.api_released.store(true, Ordering::Relaxed);
            // A queue lease or deferred drop cannot make the released
            // allocation a candidate for a new raw address binding.
            live.forget_buffer(&r.owner);
        }
    }
}

impl DescriptorHeap {
    /// End access through this bound heap at final D3D Release. Copies in
    /// other heaps have independent histories, even for CPU staging sources.
    pub fn retire_native_access(&self) {
        #[cfg(target_os = "macos")]
        self.forget_capture();
        if let Some(live) = live_cell().get() {
            let (gpu, cpu) = self.storage_bases();
            let live = live.write().unwrap();
            LIVE_RESOURCE_HEAPS.release(cpu);
            LIVE_SAMPLER_HEAPS.release(cpu);
            if let Some(h) = live.heaps.get(&gpu) {
                h.owner.api_released.store(true, Ordering::Relaxed);
            }
        }
    }
}

impl Registration {
    pub(in crate::metal) fn recorded(&self) -> RecordedResource {
        RecordedResource(Arc::downgrade(&self.owner))
    }

    pub(in crate::metal) fn new(
        r: &Resource,
        explicit: bool,
        alias: Option<Arc<AtomicBool>>,
        creation_usage: MTLTextureUsage,
    ) -> Option<Box<Self>> {
        if !enabled() {
            return None;
        }
        let owner = Arc::new(Resident {
            submitted: AtomicBool::new(false),
            history: invalidation::History::capture(r),
            generation: Generation::new(),
            base: r.gpu_va,
            api_released: AtomicBool::new(false),
            allocation: r.allocation().retain(),
            explicit: if explicit { OnceLock::from(()) } else { OnceLock::new() },
            flags: r.desc.Flags,
            placement: r.placed_in.as_ref().map(|heap| placement::Placement {
                heap: heap.clone(),
                span: r.placed_span,
                alias: alias.expect("placed resource has an overlap flag"),
            }),
            transient_depth: OnceLock::new(),
            depth_parent: r.texture().filter(|_| r.placed_in.is_some()
                && matches!(r.desc.Format, 19 | 20)).map(|t| t.retain()),
            published: Mutex::default(),
            retired: OnceLock::new(),
        });
        if let Some(p) = owner.placement.as_ref().filter(|_| owner.history.is_some()) {
            registry().write().unwrap().placed_images.insert(
                Arc::as_ptr(&p.alias) as usize,
                RecordedResource(Arc::downgrade(&owner)),
            );
        }
        if let Some(b) = r.buffer() {
            let bytes = r.desc.Width.min(b.length() as u64);
            let mut live = registry().write().unwrap();
            if r.placed_in.is_some() {
                live.longest_placed_buffer = live.longest_placed_buffer.max(bytes);
            }
            live.buffers
                .entry(r.gpu_va)
                .or_default()
                .push((bytes, owner.clone()));
        }
        Some(Box::new(Self {
            owner,
            keys: Mutex::new(Vec::new()),
            tex_views: Mutex::new(Vec::new()),
            creation_usage,
        }))
    }

    #[inline]
    pub(in crate::metal::native) fn cached_tex_view(&self, key: &TexViewKey) -> Option<Generation> {
        let mut cache = self.tex_views.lock().unwrap();
        let pos = cache.iter().position(|(k, _)| k == key)?;
        let entry = cache[pos];
        if pos != 0 {
            cache[..=pos].rotate_right(1);
        }
        Some(entry.1)
    }

    pub(in crate::metal::native) fn cache_tex_view(&self, key: TexViewKey, gen_id: Generation) {
        let mut cache = self.tex_views.lock().unwrap();
        if let Some(pos) = cache.iter().position(|(k, _)| k == &key) {
            cache[pos].1 = gen_id;
            if pos != 0 {
                cache[..=pos].rotate_right(1);
            }
            return;
        }
        if cache.len() == MAX_TEX_VIEW_MEMO {
            cache.pop();
        }
        cache.insert(0, (key, gen_id));
    }

    pub(in crate::metal) fn atomic_texture(&self) -> bool {
        self.creation_usage.contains(MTLTextureUsage::ShaderAtomic)
    }

    #[cfg(test)]
    pub(in crate::metal) fn published_source(&self, id: u64) -> Option<Retained<MtlTexture>> {
        self.owner.published.lock().unwrap().get(&id).map(|p| p.source.clone())
    }

    pub(in crate::metal) fn publish(&self, p: view_pool::PooledView, id: u64, view: &MtlTexture) {
        let source = ProtocolObject::<dyn MTLAllocation>::from_ref(view);
        let separate = !std::ptr::eq(source, &*self.owner.allocation);
        if separate {
            // A pool slot was just created on this device. Stage residency
            // before returning its ID to the descriptor writer. The last
            // submission lease removes it together with the parent.
            device().expect("native view pool device").add_resident(source);
        } else if self.owner.placement.is_some() {
            // A resident heap suffices for ordinary blits. A pooled copy
            // of a placed texture's default view can still fail Metal 4
            // shader validation and lose stores with heap-only membership.
            // Register its actual source once, until the last GPU lease.
            self.owner.explicit.get_or_init(|| {
                device().expect("native view pool device").add_resident(source);
            });
        }
        self.owner.published.lock().unwrap().insert(
            p.id,
            PublishedView { chunk: p.slot.chunk, source_id: id, separate, source: view.retain(), projections: Vec::new() },
        );
    }

    pub(in crate::metal) fn retire<'a>(
        self: Box<Self>,
        views: impl Iterator<Item = &'a Retained<MtlTexture>>,
        slots: &mut Vec<PoolSlot>,
    ) {
        {
            let mut live = registry().write().unwrap();
            live.forget_buffer(&self.owner);
            if let Some(p) = &self.owner.placement {
                live.placed_images.remove(&(Arc::as_ptr(&p.alias) as usize));
            }
            for key in self.keys.into_inner().unwrap() {
                if live.views.get_mut(&key).is_some_and(|v| v.retire(&self.owner)) {
                    live.views.remove(&key);
                }
            }
            // Mark retirement before unlocking. A later submission must
            // reject even if an earlier GPU lease still owns the allocation.
            if Arc::strong_count(&self.owner) > 1 || Arc::weak_count(&self.owner) != 0 {
                let _ = self
                    .owner
                    .retired
                    .set((views.cloned().collect(), std::mem::take(slots)));
            }
        }
    }
}

/// D3D supplies the resource for indirect arguments, counts and predicates.
/// Keep its generation through deferred recording. A bare GPU address could
/// name several live placed buffers, even when the bytes are identical.
#[derive(Clone, Copy)]
pub struct IndirectBuffer {
    va: u64,
    base: u64,
    remaining: u64,
    generation: Option<Generation>,
}

impl IndirectBuffer {
    pub fn new(r: &Resource, offset: u64) -> Option<Self> {
        if !r.desc.is_buffer() {
            return None;
        }
        Some(Self {
            va: r.gpu_va.checked_add(offset)?,
            base: r.gpu_va,
            remaining: r.desc.Width.checked_sub(offset)?,
            generation: r.native.as_ref().map(|n| n.owner.generation),
        })
    }

    /// Check the D3D offset, the address read by Metal and the full extent
    /// in this buffer before accessing CPU shadows or encoding commands.
    pub fn covers(self, bytes: u64, alignment: u64) -> bool {
        alignment != 0
            && (self.va - self.base) % alignment == 0
            && self.va % alignment == 0
            && bytes <= self.remaining
            && self.va.checked_add(bytes).is_some()
    }

    pub(in crate::metal) fn address(self) -> BufferAddress {
        BufferAddress::Named {
            va: self.va,
            base: self.base,
            generation: self.generation,
        }
    }
}

/// Only a volatile descriptor may select a new address at submission.
/// A fixed IA, predicate, indirect or root binding must still name its
/// recording-time allocation, even if the same VA has since been reused.
#[derive(Clone, Copy)]
pub(in crate::metal) enum BufferAddress {
    Volatile(u64),
    Recorded(u64, Option<Generation>),
    Named {
        va: u64,
        base: u64,
        generation: Option<Generation>,
    },
}

impl From<u64> for BufferAddress {
    fn from(va: u64) -> Self {
        Self::Volatile(va)
    }
}

impl BufferAddress {
    pub(super) fn capture(va: u64) -> Self {
        Self::Recorded(va, registry().read().unwrap().address_generation(va))
    }

    pub(super) fn fixed(self) -> Self {
        match self {
            Self::Volatile(va) => Self::capture(va),
            other => other,
        }
    }

    pub(in crate::metal) fn va(self) -> u64 {
        match self {
            Self::Volatile(va) | Self::Recorded(va, _) | Self::Named { va, .. } => va,
        }
    }
}

impl Registry {
    fn bound_heap(&self, bound: BoundHeap, expected: u32) -> Result<&HeapRecord, String> {
        let base = bound.base;
        let heap = self
            .heaps
            .get(&base)
            .ok_or_else(|| format!("no live bound heap at {base:#x}"))?;
        if Some(heap.owner.generation) != bound.generation {
            return Err(format!("no live bound heap of the recorded generation at {base:#x}"));
        }
        if heap.kind != expected {
            return Err("wrong descriptor heap kind".into());
        }
        Ok(heap)
    }

    // Check the whole recorded interval even if the entry can exclude
    // individual views at execution. No unrelated heap tail is accessible.
    fn slot_range(
        &self,
        bound: BoundHeap,
        table: u64,
        access: &dxil_metal::native_dxil::ResourceAccess,
        required_slots: u32,
        keep: &mut Pins,
    ) -> Result<(usize, std::ops::Range<u32>), String> {
        let expected = if access.class == Class::Sampler {
            heap_kind::SAMPLER
        } else {
            heap_kind::CBV_SRV_UAV
        };
        let heap = self.bound_heap(bound, expected)?;
        let stride = size_of::<Slot>() as u64;
        let first = table
            .checked_sub(bound.base)
            .filter(|d| d % stride == 0)
            .ok_or("misaligned or foreign descriptor table")?
            / stride;
        let remaining = u64::from(heap.count)
            .checked_sub(first)
            .ok_or("table beyond bound heap")?;
        if remaining < u64::from(required_slots) {
            return Err(format!(
                "typed raster-ordered argument requires {required_slots} slots, only {remaining} remain"
            ));
        }
        let indices = access
            .descriptor_range(remaining as u32)
            .map_err(|e| e.to_string())?;
        heap.owner.pin(keep)?;
        Ok((heap.cpu + (first * stride) as usize, indices))
    }

    pub(super) fn slots(
        &self,
        bound: BoundHeap,
        table: u64,
        access: &dxil_metal::native_dxil::ResourceAccess,
        required_slots: u32,
        keep: &mut Pins,
    ) -> Result<impl Iterator<Item = (u32, usize, Slot)> + '_, String> {
        let (base, indices) = self.slot_range(bound, table, access, required_slots, keep)?;
        // The iterator borrows the registry, excluding heap destruction.
        // D3D writers must leave candidate slots stable from submission to
        // GPU completion. Never form a slice over unrelated mutable entries.
        Ok(indices.map(move |index| {
            let ptr = (base + index as usize * size_of::<Slot>()) as *const Slot;
            (index, ptr as usize, unsafe { ptr.read_unaligned() })
        }))
    }

    pub(super) fn buffer(
        &self,
        address: impl Into<BufferAddress>,
        bytes: u64,
        keep: &mut Pins,
    ) -> Result<(), String> {
        self.buffer_end(address, bytes, None, keep).map(|_| ())
    }

    fn address_generation(&self, va: u64) -> Option<Generation> {
        let (start, len, owner) = self.unique_buffer(va).ok()?;
        (va - start < len && !owner.released()).then_some(owner.generation)
    }

    fn forget_buffer(&mut self, owner: &Arc<Resident>) {
        if let Some(bufs) = self.buffers.get_mut(&owner.base) {
            bufs.retain(|(_, o)| !Arc::ptr_eq(o, owner));
            if bufs.is_empty() {
                self.buffers.remove(&owner.base);
            }
        }
    }

    fn unique_buffer(&self, va: u64) -> Result<(u64, u64, &Arc<Resident>), String> {
        placement::unique_address(&self.buffers, self.longest_placed_buffer, va, |owner| {
            owner.placement.as_ref().is_some_and(placement::Placement::may_alias)
        })
    }

    pub(super) fn buffer_end(
        &self,
        address: impl Into<BufferAddress>,
        bytes: u64,
        class: Option<Class>,
        keep: &mut Pins,
    ) -> Result<u64, String> {
        let address = address.into();
        let va = address.va();
        let (start, len, owner) = match address {
            BufferAddress::Named { base, generation, .. } => {
                let (len, owner) = self.named_buffer(base, generation)?;
                (base, *len, owner)
            }
            _ => self.unique_buffer(va)?,
        };
        if let BufferAddress::Recorded(_, generation) = address {
            if generation != Some(owner.generation) {
                return Err("recorded buffer address has no matching live owner".into());
            }
        }
        let end = Self::check_buffer(owner, start, len, va, bytes, class)?;
        owner.pin(keep)?;
        Ok(end)
    }

    fn named_buffer(
        &self,
        base: u64,
        generation: Option<Generation>,
    ) -> Result<&(u64, Arc<Resident>), String> {
        self.buffers
            .get(&base)
            .and_then(|entries| entries.iter().find(|(_, r)| Some(r.generation) == generation))
            .ok_or_else(|| "named buffer has no matching live owner".into())
    }

    // The registry lock keeps the publication live. The caller pins every
    // admitted owner before releasing that lock.
    // Only a tracked write (including a tracked copy) selects its exact
    // generation. Raw bytes must also identify one unambiguous allocation.
    pub(super) fn view_buffer(
        &self,
        owner: &Arc<Resident>,
        exact: Option<Generation>,
        va: u64,
        bytes: u64,
        class: Class,
    ) -> Result<(), String> {
        if exact.is_none() && self.address_generation(va) != Some(owner.generation) {
            return Err("view address no longer identifies its backing allocation".into());
        }
        let (len, _) = self.named_buffer(owner.base, Some(owner.generation))?;
        Self::check_buffer(owner, owner.base, *len, va, bytes, Some(class)).map(|_| ())
    }

    fn check_buffer(
        owner: &Resident,
        start: u64,
        len: u64,
        va: u64,
        bytes: u64,
        class: Option<Class>,
    ) -> Result<u64, String> {
        let end = va.checked_sub(start).and_then(|n| n.checked_add(bytes));
        if bytes == 0 || end.is_none_or(|end| end > len) {
            return Err(format!(
                "buffer range {va:#x} + {bytes} is outside a live allocation"
            ));
        }
        match class {
            Some(Class::Uav) if owner.flags & resource_flags::ALLOW_UNORDERED_ACCESS == 0 => {
                return Err("buffer lacks ALLOW_UNORDERED_ACCESS".into())
            }
            Some(Class::Srv) if owner.flags & resource_flags::DENY_SHADER_RESOURCE != 0 => {
                return Err("buffer has DENY_SHADER_RESOURCE".into())
            }
            _ => {}
        }
        start
            .checked_add(len)
            .ok_or_else(|| "buffer end overflow".into())
    }

    pub(super) fn view(
        &self,
        class: Class,
        slot: Slot,
        exact: Option<Generation>,
        keep: &mut Pins,
    ) -> Result<(&Arc<Resident>, &View, Slot), String> {
        self.view_with_stride(class, slot, exact, None, keep)
    }

    pub(super) fn view_with_stride(
        &self,
        class: Class,
        slot: Slot,
        exact: Option<Generation>,
        structured_stride: Option<u32>,
        keep: &mut Pins,
    ) -> Result<(&Arc<Resident>, &View, Slot), String> {
        let missing = "no matching live view for the final descriptor bytes";
        let p = match self.publication((class, slot), exact, missing) {
            Ok(p) => p,
            Err(_) if exact.is_none() => match structured_stride {
                Some(stride) => self.structured_publication((class, slot), stride, missing)?,
                None => return Err(self.publication((class, slot), exact, missing).err().unwrap().into()),
            },
            Err(e) => return Err(e.into()),
        };
        let Fact::View(fact) = &p.fact else {
            return Err(missing.into());
        };
        let owner = &p.owner;
        owner.pin(keep)?;
        let view = fact.as_ref().map_err(|e| e.to_string())?;
        if matches!(view, View::Texture { .. })
            && slot.gpu_va != 0
            && self.address_generation(slot.gpu_va) != Some(owner.generation)
        {
            return Err("view address no longer identifies its backing allocation".into());
        }
        Ok((owner, view, owner.source(slot, keep)?))
    }

    /// Look up a live texture view for sibling-view dimension projection checks
    /// without pinning into `keep.allocations` or locking `owner.published`.
    /// Callers must call `owner.pin(keep)?` if a projection actually activates.
    #[inline]
    pub(super) fn view_for_projection(
        &self,
        class: Class,
        slot: Slot,
        exact: Generation,
    ) -> Result<(&Arc<Resident>, &View), String> {
        let missing = "no matching live view for the final descriptor bytes";
        let p = self.publication((class, slot), Some(exact), missing)?;
        let Fact::View(fact) = &p.fact else {
            return Err(missing.into());
        };
        if p.owner.released() {
            return Err("D3D owner was released before submission".into());
        }
        let view = fact.as_ref().map_err(|e| e.to_string())?;
        Ok((&p.owner, view))
    }
}
