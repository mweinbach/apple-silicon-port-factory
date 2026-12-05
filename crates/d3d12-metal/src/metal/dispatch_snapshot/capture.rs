//! Recording is one-shot. The optional catalog retains Metal objects, never
//! dereferences the hazard tracker's opaque Resource identity keys. A Resource
//! can move in Rust and a descriptor copy need not go through the view builder.

use super::transfer::{barrier, Encoder, Footprint, Shared};
use super::*;
use crate::metal::{
    binding::{self, RootState, UploadRing},
    device,
    passtiming::ContributorKey,
    pipeline::ComputePipeline,
    queue::MtlCommandBuffer,
    resource::{Backing, MtlBuffer, Resource, SWIZZLE_IDENTITY},
    views,
};
use dxil_metal::{DescriptorRangeType, RootParameterLayoutKind, RootSignature};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc, Condvar, Mutex, OnceLock,
};
use std::time::Duration;

pub mod slots;
mod submission;
mod subset;
pub(super) use submission::replay_feedback;
pub(crate) use submission::{clear_recording, commit};

// While the selected recording awaits submission, a released resource can
// return its pooled view ID to the allocator. An identical ID could then
// name a different view even if both GPU copies of the descriptor match.
const COLLECT: u8 = 0;
const WATCH_RELEASES: u8 = 1;
const STOP: u8 = 2;

struct Recorder {
    dest: PathBuf,
    subset: Option<subset::Selection>,
    recipe: Option<u128>,
    groups: Option<[u32; 3]>,
    index: u64,
    phase: AtomicU8,
    catalog: Mutex<Catalog>,
    result: Mutex<Option<Result<PathBuf, String>>>,
    ready: Condvar,
}

// Some guests redirect the runner's stderr. Report to its configured log
// as well, while keeping recorder feedback visible to standalone harnesses.
fn report(level: log::Level, message: std::fmt::Arguments<'_>) {
    log::log!(target: "dispatch_capture", level, "[dispatch capture] {message}");
    eprintln!("[dispatch capture] {message}");
}

#[inline]
fn config() -> &'static Result<Option<Recorder>, String> {
    static CONFIG: OnceLock<Result<Option<Recorder>, String>> = OnceLock::new();
    CONFIG.get_or_init(|| {
        let result = Recorder::from_env();
        if let Err(e) = &result {
            report(log::Level::Error, format_args!("disabled: {e}"));
        }
        result
    })
}

fn parse_groups(value: &str) -> Result<[u32; 3], &'static str> {
    const INVALID: &str = "PORT_D3D12_DISPATCH_GROUPS needs three positive decimal counts X,Y,Z";
    let mut parts = value.split(',');
    let mut groups = [0; 3];
    for axis in &mut groups {
        let part = parts.next().ok_or(INVALID)?;
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(INVALID);
        }
        *axis = part.parse().map_err(|_| INVALID)?;
        if *axis == 0 {
            return Err(INVALID);
        }
    }
    if parts.next().is_some() {
        return Err(INVALID);
    }
    Ok(groups)
}

impl Recorder {
    fn from_env() -> Result<Option<Self>, String> {
        let Some(file) = std::env::var_os("PORT_D3D12_DISPATCH_CAPTURE").filter(|v| !v.is_empty()) else {
            return Ok(None);
        };
        let dest = PathBuf::from(file);
        if dest.exists() {
            return Err(format!("{} already exists, choose a fresh path", dest.display()));
        }
        let option = |key| {
            std::env::var_os(key)
                .filter(|s| !s.is_empty())
                .map(|s| s.into_string().map_err(|_| format!("invalid {key}")))
                .transpose()
        };
        let recipe = option("PORT_D3D12_DISPATCH_RECIPE")?
            .map(|s| {
                if s.len() != 32 {
                    return Err("PORT_D3D12_DISPATCH_RECIPE needs the full 32 hex digits");
                }
                u128::from_str_radix(&s, 16).map_err(|_| "invalid PORT_D3D12_DISPATCH_RECIPE")
            })
            .transpose()?;
        let groups = option("PORT_D3D12_DISPATCH_GROUPS")?
            .as_deref()
            .map(parse_groups)
            .transpose()?;
        let index = option("PORT_D3D12_DISPATCH_INDEX")?
            .unwrap_or_else(|| "0".into())
            .parse()
            .map_err(|_| "invalid zero-based PORT_D3D12_DISPATCH_INDEX")?;
        let subset = std::env::var_os("PORT_D3D12_DISPATCH_TEXTURE_SUBSET")
            .map(|s| subset::Selection::parse(s.to_str().ok_or("non-UTF8 texture subset")?))
            .transpose()?;
        let trigger = std::env::var_os("PORT_D3D12_DISPATCH_TRIGGER")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        if let Some(path) = &trigger {
            if path == &dest {
                return Err("dispatch trigger and capture need separate paths".into());
            }
            report(
                log::Level::Info,
                format_args!("counting starts when {} exists", path.display()),
            );
        }
        if let Some(grid) = groups {
            report(log::Level::Info, format_args!("matching direct dispatch group counts {grid:?}"));
        }
        report(
            log::Level::Info,
            format_args!("waiting for matching direct dispatch {index} -> {}", dest.display()),
        );
        slots::set_tracking(true);
        Ok(Some(Self {
            dest,
            subset,
            recipe,
            groups,
            index,
            phase: AtomicU8::new(COLLECT),
            catalog: Mutex::new(Catalog {
                trigger,
                ..Catalog::default()
            }),
            result: Mutex::new(None),
            ready: Condvar::new(),
        }))
    }

    fn stop_tracking(&self) -> (HashSet<usize>, slots::Table) {
        let mut c = self.catalog.lock().unwrap();
        self.phase.store(STOP, Ordering::Relaxed);
        slots::set_tracking(false);
        (std::mem::take(&mut c.released), std::mem::take(&mut c.slots))
    }

    fn complete(&self, result: Result<(), String>) {
        self.stop_tracking();
        let mut status = self.result.lock().unwrap();
        if status.is_some() {
            return;
        }
        match &result {
            Ok(()) => report(log::Level::Info, format_args!("wrote {}", self.dest.display())),
            Err(e) => report(log::Level::Error, format_args!("rejected: {e}")),
        }
        *status = Some(result.map(|_| self.dest.clone()));
        self.ready.notify_all();
    }
}

/// Wait for publication or rejection, without driving submission. Flush the
/// recording queue first. Timeline completion can precede Metal's feedback.
pub fn wait_for_capture(timeout: Duration) -> Result<PathBuf, String> {
    let r = config().as_ref().map_err(Clone::clone)?.as_ref().ok_or("dispatch capture is disabled")?;
    let (result, _) = r.ready.wait_timeout_while(r.result.lock().unwrap(), timeout, |s| s.is_none()).unwrap();
    result.clone().ok_or("timed out waiting for a matching submitted dispatch and GPU feedback")?
}

#[inline]
fn active() -> Option<&'static Recorder> {
    config().as_ref().ok()?.as_ref().filter(|r| r.phase.load(Ordering::Relaxed) == COLLECT)
}

#[inline]
pub(crate) fn armed() -> bool {
    active().is_some()
}

pub(crate) fn note_indirect() {
    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| {
        report(
            log::Level::Info,
            format_args!("skipping indirect and predicated compute, only direct dispatches count"),
        )
    });
}

struct Recipe {
    key: u128,
    dxil: Vec<u8>,
    scheduling: ComputeSchedulingOpts,
    variants: HashMap<u64, ContributorKey>,
}

#[derive(Default)]
struct Catalog {
    trigger: Option<PathBuf>,
    count: u64,
    slots: slots::Table,
    pipelines: HashMap<u64, Recipe>,
    heaps: HashMap<u64, (u32, Retained<MtlBuffer>)>,
    resources: HashMap<usize, Allocation>,
    released: HashSet<usize>,
}

// The retained Metal buffers/textures support cross-thread use. Access to this
// metadata is serialized until the recording thread takes sole ownership.
unsafe impl Send for Catalog {}

impl Catalog {
    // The recording lock orders the first observation with the occurrence
    // counter. Keep collecting resources and copied views during startup.
    fn triggered(&mut self) -> Result<bool, String> {
        let Some(path) = &self.trigger else {
            return Ok(true);
        };
        match path.metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!("dispatch trigger {}: {e}", path.display())),
            Ok(m) if !m.is_file() => Err(format!(
                "dispatch trigger {} must be a regular file",
                path.display()
            )),
            Ok(_) => {
                self.trigger = None;
                Ok(true)
            }
        }
    }
}

#[inline]
fn track(f: impl FnOnce(&mut Catalog)) {
    if let Some(r) = active() {
        let mut c = r.catalog.lock().unwrap();
        if r.phase.load(Ordering::Relaxed) == COLLECT {
            f(&mut c);
        }
    }
}

pub(crate) fn record_pipeline(
    key: &ContributorKey,
    rs: &RootSignature,
    dxil: &[u8],
    scheduling: ComputeSchedulingOpts,
) {
    let Some(r) = active() else { return };
    track(|c| {
        let v = key.variant;
        let recipe = key.portable_recipe_key.unwrap_or_else(|| {
            crate::metal::pso_manifest::compute_recipe_key(rs, dxil, v.pin_tg, v.immut_opt)
        });
        if r.recipe.is_some_and(|filter| filter != recipe) {
            return;
        }
        c.pipelines.insert(
            key.pso_uid,
            Recipe {
                key: recipe,
                dxil: dxil.to_vec(),
                scheduling,
                variants: HashMap::from([(v.tbuf_spec_gen, key.clone())]),
            },
        );
    });
}

pub(crate) fn record_variant(key: &ContributorKey) {
    track(|c| {
        if let Some(p) = c.pipelines.get_mut(&key.pso_uid) {
            p.variants.insert(key.variant.tbuf_spec_gen, key.clone());
        }
    });
}

pub(crate) fn record_heap(kind: u32, b: &Retained<MtlBuffer>) {
    track(|c| {
        c.heaps.insert(b.gpuAddress(), (kind, b.clone()));
    });
}

pub(crate) fn forget_heap(base: u64) {
    track(|c| {
        c.heaps.remove(&base);
    });
}

#[derive(Clone, Copy)]
pub(crate) enum LiveView {
    Texture(ViewKey),
    Buffer(BufferViewKey),
}
impl From<ViewKey> for LiveView {
    fn from(v: ViewKey) -> Self {
        Self::Texture(v)
    }
}
impl From<BufferViewKey> for LiveView {
    fn from(v: BufferViewKey) -> Self {
        Self::Buffer(v)
    }
}

struct Allocation {
    generation: u64,
    desc: ResourceDesc,
    backing: Backing,
    va: u64,
    placed: Option<(usize, u64, u64)>,
    views: HashMap<u64, LiveView>,
    origins: HashMap<(bool, views::Entry), Option<ViewDesc>>,
}

fn key(backing: &Backing) -> usize {
    match backing {
        Backing::Buffer(b) => Retained::as_ptr(b) as usize,
        Backing::Texture(t) => Retained::as_ptr(t) as usize,
    }
}

pub(crate) fn record_resource(r: &Resource, placed: Option<(usize, u64, u64)>) {
    track(|c| {
        let mut views = HashMap::new();
        if let Some(t) = r.texture() {
            let id = unsafe { std::mem::transmute::<MTLResourceID, u64>(t.gpuResourceID()) };
            views.insert(
                id,
                LiveView::Texture(ViewKey {
                    format: t.pixelFormat().0,
                    ty: t.textureType().0,
                    mips: (0, t.mipmapLevelCount() as u32),
                    slices: (0, t.arrayLength() as u32),
                    swizzle: SWIZZLE_IDENTITY,
                    min_lod_bits: 0,
                }),
            );
        }
        let k = key(&r.backing);
        let generation = c.slots.add(k);
        c.resources.insert(
            k,
            Allocation {
                generation,
                desc: r.desc,
                backing: r.backing.clone(),
                va: r.gpu_va,
                placed,
                views,
                origins: HashMap::new(),
            },
        );
    });
}

pub(crate) fn forget_resource(r: &Resource) {
    let Ok(Some(recorder)) = config() else { return };
    if recorder.phase.load(Ordering::Relaxed) == STOP {
        return;
    }
    let mut c = recorder.catalog.lock().unwrap();
    c.slots.remove(key(&r.backing));
    match recorder.phase.load(Ordering::Relaxed) {
        COLLECT => {
            c.resources.remove(&key(&r.backing));
        }
        WATCH_RELEASES => {
            c.released.insert(key(&r.backing));
        }
        _ => {}
    }
}

#[inline]
pub(crate) fn record_view(r: &Resource, view: impl Into<LiveView>, id: impl FnOnce() -> u64) {
    track(|c| {
        if let Some(a) = c.resources.get_mut(&key(&r.backing)) {
            a.views.insert(id(), view.into());
        }
    });
}

// Metal can intern two D3D descriptions. Accept an actual recorded key
// only when the ID, bias and every active sampler field agree. Never merge
// different filters, clamps or address modes just because Metal interned them.
pub(crate) fn resolve_sampler(mut keys: impl Iterator<Item = [u32; 13]>) -> Option<[u32; 13]> {
    fn active(mut key: [u32; 13]) -> [u32; 13] {
        if key[0] & 0x40 == 0 {
            key[5] = 0;
        }
        if (key[0] >> 7) & 3 != 1 {
            key[6] = 0;
        }
        if !key[1..4].contains(&4) {
            key[7..11].fill(0);
        }
        key
    }
    let mut actual = keys.next()?;
    for other in keys {
        if active(actual) != active(other) {
            log::debug!(target:"dispatch_capture", "ambiguous sampler words {actual:?} and {other:?}");
            return None;
        }
        actual = actual.min(other);
    }
    Some(actual)
}

impl ViewDesc {
    // Ignore padding and inactive union members. They can differ across
    // repeated creations of the same view and need not be initialized.
    pub(super) fn from_d3d(uav: bool, bytes: Option<&[u8; 40]>) -> Option<Self> {
        let Some(d) = bytes else { return Some(Self::Default) };
        let mut words: [u32; 10] =
            std::array::from_fn(|i| u32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap()));
        let used = match (uav, words[1]) {
            (false, 1) => 9,
            (false, 2) => 7, // Texture1D has no plane field
            (false, 3) => 9,
            (false, 4) => 8,
            (false, 5) => 10,
            (false, 8 | 9) => 7,
            (false, 10) => 9,
            (true, 1) => 9,
            (true, 4) => 4,
            (true, 5) => 6,
            (true, 8) => 5,
            _ => return None,
        };
        if !uav {
            words[3] = 0;
        }
        words[used..].fill(0);
        Some(Self::Explicit(words))
    }
}

pub(crate) fn record_descriptor(r: &Resource, uav: bool, entry: views::Entry, desc: Option<&[u8; 40]>) {
    track(|c| {
        if let Some(a) = c.resources.get_mut(&key(&r.backing)) {
            let origin = ViewDesc::from_d3d(uav, desc);
            let old = a.origins.entry((uav, entry)).or_insert(origin);
            // Different D3D views (e.g. structured strides) can share
            // identical Metal bytes. Never invent provenance for a copy.
            if *old != origin {
                *old = None;
            }
        }
    });
}

// A descriptor can be updated between recording and submission. Resolve the
// proposed graph while recording, then prove its root and used entries against
// GPU copies on both sides. A mismatch invalidates the entire capture.
struct Check {
    buffer: Retained<MtlBuffer>,
    offset: usize,
    expected: Vec<u8>,
    label: String,
    slot: Option<(usize, Option<slots::Tagged>)>,
}

// Build the address map once from the frozen catalog. Adjacent allocations
// may touch. A point inside two live allocations must still be rejected,
// even if one is wholly contained in the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    None,
    One(usize),
    Aliased,
}

fn addresses(ranges: impl IntoIterator<Item = (usize, u64, u64)>) -> BTreeMap<u64, Owner> {
    let mut events = Vec::new();
    for (key, va, width) in ranges {
        if va != 0 && width != 0 {
            events.push((va, true, key));
            if let Some(end) = va.checked_add(width) {
                events.push((end, false, key));
            }
        }
    }
    events.sort_unstable();
    let mut active = BTreeSet::new();
    let mut map = BTreeMap::new();
    for (va, begin, key) in events {
        if begin {
            active.insert(key);
        } else {
            active.remove(&key);
        }
        map.insert(
            va,
            match active.len() {
                0 => Owner::None,
                1 => Owner::One(*active.first().unwrap()),
                _ => Owner::Aliased,
            },
        );
    }
    map
}

struct Graph<'a> {
    recorder: &'a Recorder,
    catalog: &'a Catalog,
    heaps: [u64; 2],
    ids: HashMap<usize, u32>,
    heap_ids: HashMap<usize, u32>,
    addresses: OnceLock<BTreeMap<u64, Owner>>,
    views: OnceLock<HashMap<u64, Option<(usize, LiveView)>>>,
    untracked_array_uav: bool,
    untracked_slice_srvs: HashSet<u32>,
    images: Vec<ResourceImage>,
    backing: Vec<Backing>,
    checks: Vec<Check>,
}

impl Graph<'_> {
    fn id(&mut self, key: usize) -> u32 {
        if let Some(&id) = self.ids.get(&key) {
            return id;
        }
        let a = &self.catalog.resources[&key];
        let placement = a.placed.map(|(heap, start, end)| {
            let next = self.heap_ids.len() as u32;
            Placement { heap: *self.heap_ids.entry(heap).or_insert(next), start, end }
        });
        let id = self.images.len() as u32;
        self.ids.insert(key, id);
        self.images.push(ResourceImage { desc: a.desc, placement, before: vec![], after: vec![] });
        self.backing.push(a.backing.clone());
        id
    }

    fn address(&mut self, va: u64) -> Result<(u32, u64), String> {
        let map = self
            .addresses
            .get_or_init(|| addresses(self.catalog.resources.iter().map(|(&k, a)| (k, a.va, a.desc.Width))));
        let k = match map.range(..=va).next_back().map(|(_, &o)| o) {
            Some(Owner::One(k)) => k,
            Some(Owner::Aliased) => return Err(format!("ambiguous aliased GPU address {va:#x}")),
            _ => return Err(format!("unidentified or null GPU address {va:#x}")),
        };
        let offset = va - self.catalog.resources[&k].va;
        Ok((self.id(k), offset))
    }

    fn view(&mut self, id: u64) -> Result<(u32, LiveView), String> {
        // Invert once. A large retained set must not rescan every live
        // resource for every texture. Ambiguous IDs still fail closed.
        let views = self.views.get_or_init(|| {
            let mut views = HashMap::new();
            for (&key, allocation) in &self.catalog.resources {
                for (&id, &view) in &allocation.views {
                    views.entry(id).and_modify(|owner| *owner = None).or_insert(Some((key, view)));
                }
            }
            views
        });
        let (k, v) = views
            .get(&id)
            .ok_or_else(|| format!("unidentified or null texture ID {id:#x}"))?
            .ok_or_else(|| format!("ambiguous texture ID {id:#x}"))?;
        Ok((self.id(k), v))
    }

    fn location(&self, base: u64, slot: Slot, count: u32) -> Result<(u32, &Retained<MtlBuffer>), String> {
        let Source::Table { offset, .. } = slot.source else { return Err("expected table".into()) };
        let sampler = slot.class == DescriptorRangeType::Sampler;
        let heap = self.heaps[sampler as usize];
        let (kind, b) =
            self.catalog.heaps.get(&heap).ok_or("missing bound shader-visible descriptor heap")?;
        let first = base.checked_sub(heap).ok_or("table address below bound heap")?;
        if *kind != sampler as u32 || first % ENTRY as u64 != 0 {
            return Err("wrong heap type or misaligned table".into());
        }
        let index = (first / ENTRY as u64)
            .checked_add(offset as u64)
            .filter(|&i| i < MAX_HEAP_ENTRIES as u64)
            .ok_or("table index outside supported range")? as u32;
        let end = index
            .checked_add(count)
            .filter(|&n| n <= MAX_HEAP_ENTRIES)
            .ok_or("descriptor extent exceeds heap limit")?;
        if end as usize * ENTRY > b.length() {
            return Err("descriptor outside bound heap".into());
        }
        Ok((index, b))
    }

    fn table(&mut self, base: u64, slot: Slot, omitted: Option<u32>) -> Result<Binding, String> {
        let (index, b) = self.location(base, slot, omitted.unwrap_or(1))?;
        if let Some(n) = omitted {
            return Ok(Binding::Table { index, descriptor: Descriptor::OmittedTextures(n) });
        }
        let sampler = slot.class == DescriptorRangeType::Sampler;
        let off = index as usize * ENTRY;
        // Same application synchronization as the runtime's descriptor resolver.
        // The retained shared heap owns this in-bounds, potentially unaligned entry.
        let entry =
            unsafe { b.contents().as_ptr().cast::<u8>().add(off).cast::<[u8; ENTRY]>().read_unaligned() };
        let handle = b.contents().as_ptr() as usize + off;
        let tag = self.recorder.catalog.lock().unwrap().slots.get(handle, entry, slot.class)?;
        self.checks.push(Check {
            buffer: b.clone(),
            offset: off,
            expected: entry.to_vec(),
            label: format!("{slot:?}"),
            slot: Some((handle, tag)),
        });
        self.untracked_array_uav |= slot.array_uav() && tag.is_none();
        if slot.class == DescriptorRangeType::Srv && matches!(slot.psv_kind, 2 | 7) && tag.is_none() {
            self.untracked_slice_srvs.insert(index);
        }
        let va = word(&entry, 0);
        let tex = word(&entry, 8);
        let metadata = word(&entry, 16);
        let descriptor = if sampler {
            let words = match tag.map(|t| t.origin) {
                Some(slots::Origin::Sampler(words)) => words,
                None => views::sampler_words(va, tex, metadata)
                    .ok_or("unidentified or ambiguous sampler state or bias")?,
                _ => return Err("expected sampler description".into()),
            };
            let d = unsafe { std::mem::transmute::<[u32; 13], views::SamplerDesc>(words) };
            if views::sampler_slot(va, &d, crate::metal::native::native_sampler_layout()).to_bytes() != entry {
                return Err("sampler metadata differs from its description".into());
            }
            Descriptor::Sampler(words)
        } else if self.recorder.subset.as_ref().is_some_and(|s| s.matches(slot))
            && matches!(tag.map(|t| t.origin), Some(slots::Origin::Unwritten))
        {
            Descriptor::UnwrittenTexture
        } else if slot.fixed_texture() && entry == [0; ENTRY]
            && matches!(tag.map(|t| t.origin), None | Some(slots::Origin::Unwritten))
        {
            Descriptor::ZeroFixedSrv { untouched: tag.is_some() }
        } else if let Some(slots::Origin::NullOtherSrv(words)) = tag.map(|t| t.origin) {
            Descriptor::NullOtherSrv(words)
        } else if let Some(slots::Origin::NullTextureSrv(words)) = tag.map(|t| t.origin) {
            if slot.fixed_texture() {
                Descriptor::NullFixedTextureSrv(words)
            } else if self.recorder.subset.as_ref().is_some_and(|s| s.matches(slot)) {
                Descriptor::NullTextureSrv(words)
            } else {
                return Err("null texture requires explicit texture subset capture".into());
            }
        } else if let Some(slots::Origin::NullTextureUav(words)) = tag.map(|t| t.origin) {
            Descriptor::NullTextureUav(words)
        } else if matches!(tag.map(|t| t.origin), Some(slots::Origin::Unwritten)) {
            Descriptor::UnwrittenRaw
        } else if let Some(slots::Origin::NullBufferSrv(words)) = tag.map(|t| t.origin) {
            Descriptor::NullBufferSrv(words)
        } else if va == 0 {
            let (resource, LiveView::Texture(view)) = self.view(tex)? else {
                return Err("texture references buffer view".into());
            };
            let origin = self.origin(resource, slot.class, entry, tag)?;
            // The PFD stores source metadata. Check the exact private word
            // before removing it so a corrupted slot cannot be normalized.
            let bits = views::packed_metadata(MTLPixelFormat(view.format), MTLTextureType(view.ty), view.swizzle,
                slot.class == DescriptorRangeType::Srv && crate::metal::native::native_sampler_layout());
            if metadata >> 32 != bits >> 32 {
                return Err("texture metadata differs from its physical view".into());
            }
            Descriptor::Texture { resource, view, metadata: metadata ^ bits, origin }
        } else {
            if slot.fixed_texture() && !matches!(tag.map(|t| t.origin),
                Some(slots::Origin::View { generation: Some(_), uav: false, desc: Some(ViewDesc::Explicit(_)) }))
            {
                return Err("buffer in a fixed image requires the exact tracked original SRV write".into());
            }
            let (resource, offset) = self.address(va)?;
            let texture = if tex == 0 {
                None
            } else {
                let (resource, LiveView::Buffer(view)) = self.view(tex)? else {
                    return Err("buffer references texture view".into());
                };
                Some(BufferTexture { resource, view })
            };
            let origin = self.origin(resource, slot.class, entry, tag)?;
            Descriptor::Buffer { resource, offset, metadata, texture, origin }
        };
        // A unique description elsewhere in the allocation cannot prove
        // which D3D view was written to this mismatched array binding.
        if slot.class == DescriptorRangeType::Srv && slot.psv_kind == 9
            && cube::mismatch(slot.psv_kind, &descriptor) && tag.is_none()
        {
            return Err("projected cube-array capture requires the original tracked cube SRV write".into());
        }
        Ok(Binding::Table { index, descriptor })
    }

    fn origin(
        &self,
        resource: u32,
        class: DescriptorRangeType,
        entry: views::Entry,
        tag: Option<slots::Tagged>,
    ) -> Result<Option<ViewDesc>, String> {
        if !matches!(class, DescriptorRangeType::Srv | DescriptorRangeType::Uav) {
            return Ok(None);
        }
        let allocation = &self.catalog.resources[&key(&self.backing[resource as usize])];
        if let Some(slots::Origin::View { generation, desc, .. }) = tag.map(|t| t.origin) {
            if generation != Some(allocation.generation) {
                return Err("D3D view refers to a missing or replaced allocation".into());
            }
            return Ok(desc);
        }
        // Standalone Metal callers can write heaps directly. Only accept a
        // unique creation description for that exact allocation and entry.
        Ok(allocation.origins.get(&(class == DescriptorRangeType::Uav, entry)).copied().flatten())
    }
}

fn word(bytes: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap())
}

struct Images {
    backing: Backing,
    footprint: Footprint,
    staging: [Shared; 2],
}

pub(crate) struct Copies {
    images: Vec<Images>,
    checks: Vec<Check>,
    evidence: [Shared; 2],
    residency: Retained<ProtocolObject<dyn MTLResidencySet>>,
}

// These are immutable plans and thread-safe Metal handles. Submission serializes
// CPU reads against every new GPU submission of the same recording.
unsafe impl Send for Copies {}
unsafe impl Sync for Copies {}

impl Copies {
    fn still_live(&self, recorder: &Recorder) -> Result<(), String> {
        let (released, slots) = recorder.stop_tracking();
        if self.images.iter().any(|i| released.contains(&key(&i.backing))) {
            return Err("captured resource released before submission".into());
        }
        for check in &self.checks {
            if let Some((handle, tag)) = check.slot {
                if !slots.unchanged(handle, tag) {
                    return Err(format!(
                        "{} D3D description changed between recording and submission",
                        check.label
                    ));
                }
            }
        }
        Ok(())
    }

    fn new(backing: Vec<Backing>, snapshot: &Snapshot, checks: Vec<Check>) -> Result<Self, String> {
        // A volatile entry can change and its old resource can be released
        // before submission. Even a rejected capture must keep the extra blit
        // sources alive and resident independently of normal D3D lifetimes.
        let residency = device()
            .ok_or("no Metal device")?
            .dev
            .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
            .map_err(|e| format!("creating capture residency set: {e}"))?;
        for c in &checks {
            residency.addAllocation(ProtocolObject::from_ref(&*c.buffer));
        }
        let images = backing
            .into_iter()
            .zip(&snapshot.resources)
            .map(|(backing, r)| {
                let res: &ProtocolObject<dyn MTLResource> = match &backing {
                    Backing::Buffer(b) => ProtocolObject::from_ref(&**b),
                    Backing::Texture(t) => ProtocolObject::from_ref(&**t),
                };
                if let Some(heap) = res.heap() {
                    residency.addAllocation(ProtocolObject::from_ref(&*heap));
                } else {
                    residency.addAllocation(ProtocolObject::from_ref(res));
                }
                let footprint = Footprint::new(&r.desc)?;
                let n = footprint.staging_size;
                Ok::<_, String>(Images { backing, footprint, staging: [Shared::new(n)?, Shared::new(n)?] })
            })
            .collect::<Result<_, _>>()?;
        let n = checks.iter().map(|c| c.expected.len()).sum();
        residency.commit();
        Ok(Self { images, checks, evidence: [Shared::new(n)?, Shared::new(n)?], residency })
    }

    fn copy(&self, e: &Encoder, side: usize) {
        let mut dst = 0;
        // A complete descriptor array can occupy tens of thousands of
        // adjacent slots. Copy runs in evidence order, keeping each slot's
        // separate provenance and before/after comparison in the reader.
        let mut checks = self.checks.iter().peekable();
        while let Some(c) = checks.next() {
            let mut len = c.expected.len();
            while let Some(next) = checks.next_if(|next| {
                std::ptr::eq(&*c.buffer, &*next.buffer) && c.offset + len == next.offset
            }) {
                len += next.expected.len();
            }
            unsafe {
                e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                    &c.buffer,
                    c.offset,
                    &self.evidence[side].0,
                    dst,
                    len,
                )
            };
            dst += len;
        }
        for i in &self.images {
            i.footprint.copy(e, &i.backing, &i.staging[side], false);
        }
    }

    fn start(&self, cb: &MtlCommandBuffer, e: &Encoder) {
        cb.useResidencySet(&self.residency);
        e.barrierAfterQueueStages_beforeStages_visibilityOptions(
            MTLStages::All,
            MTLStages::Blit,
            MTL4VisibilityOptions::Device,
        );
        barrier(e, MTLStages::Dispatch | MTLStages::Blit, MTLStages::Blit);
        self.copy(e, 0);
        barrier(e, MTLStages::Blit, MTLStages::Dispatch);
    }

    pub(crate) fn finish_encoding(&self, e: &Encoder) {
        barrier(e, MTLStages::Dispatch, MTLStages::Blit);
        self.copy(e, 1);
        barrier(e, MTLStages::Blit, MTLStages::Dispatch | MTLStages::Blit);
        e.barrierAfterStages_beforeQueueStages_visibilityOptions(
            MTLStages::Blit,
            MTLStages::All,
            MTL4VisibilityOptions::Device,
        );
    }

    // Called only under the submission lock, after successful GPU feedback.
    fn download(&self, snapshot: &mut Snapshot) -> Result<(), String> {
        for buf in &self.evidence {
            let mut bytes = unsafe { buf.read() };
            for c in &self.checks {
                let (actual, tail) = bytes.split_at(c.expected.len());
                if actual != c.expected {
                    return Err(format!("{} changed between recording and GPU execution", c.label));
                }
                bytes = tail;
            }
        }
        for (r, i) in snapshot.resources.iter_mut().zip(&self.images) {
            r.before = unsafe { i.footprint.download(&i.staging[0]) };
            r.after = unsafe { i.footprint.download(&i.staging[1]) };
        }
        Ok(())
    }
}

#[cold]
#[allow(clippy::too_many_arguments)]
pub(crate) fn begin(
    cb: &MtlCommandBuffer,
    e: &Encoder,
    pso: &ComputePipeline,
    generation: Option<u64>,
    root: &RootState,
    bound: u64,
    ring: Option<&Mutex<UploadRing>>,
    heaps: [u64; 2],
    groups: [u32; 3],
) -> Option<Arc<Copies>> {
    let recorder = active()?;
    // A different grid must neither arm the trigger nor consume an occurrence.
    if recorder.groups.is_some_and(|required| groups != required) {
        return None;
    }
    let mut catalog = {
        let mut c = recorder.catalog.lock().unwrap();
        if recorder.phase.load(Ordering::Relaxed) != COLLECT {
            return None;
        }
        if let Some(filter) = recorder.recipe {
            if c.pipelines.get(&pso.uid).is_none_or(|p| p.key != filter) {
                return None;
            }
        }
        match c.triggered() {
            Ok(true) => (),
            Ok(false) => return None,
            Err(e) => {
                recorder.phase.store(STOP, Ordering::Relaxed);
                drop(c);
                recorder.complete(Err(e));
                return None;
            }
        }
        let index = c.count;
        c.count += 1;
        if log::log_enabled!(target: "dispatch_capture",log::Level::Debug) {
            if let Some(p) = c.pipelines.get(&pso.uid) {
                log::debug!(target: "dispatch_capture","index={index} recipe={:032x} entry={} groups={groups:?}",p.key,pso.shader.function_name);
            }
        }
        if index != recorder.index {
            return None;
        }
        recorder.phase.store(WATCH_RELEASES, Ordering::Relaxed);
        // Keep tracking descriptor writes until submission. Two different
        // origins can be byte-identical on both GPU copies of the heap.
        let mut selected = std::mem::take(&mut *c);
        c.slots = std::mem::take(&mut selected.slots);
        selected
    };
    let mut prepare = || -> Result<(Snapshot, Copies), String> {
        let p = catalog.pipelines.remove(&pso.uid).ok_or("no original DXIL for the bound pipeline")?;
        report(
            log::Level::Info,
            format_args!(
                "selected recipe={:032x} shader={:032x} producer={} entry={} groups={groups:?}",
                p.key,
                pso.shader.key,
                pso.shader.producer.as_str(),
                pso.shader.function_name
            ),
        );
        if !dxil_metal::CompilerPolicy::Msc.accepts(pso.shader.producer)
            || pso.shader.native_bindings.is_some()
        {
            return Err("reference capture needs the compatible MSC path. Set PORT_SHADER_COMPILER=msc and replay native candidates offline".into());
        }
        let key = p
            .variants
            .get(&generation.ok_or("unknown bound specialization")?)
            .ok_or("unrecorded bound specialization")?;
        let v = key.variant;
        if key.stages.cs != Some(pso.shader.key)
            || pso.threadgroup != v.threadgroup
            || p.scheduling.cache_key_salt() != v.sched_salt
        {
            return Err("pipeline identity changed after creation".into());
        }
        if root.rs.as_ref().is_none_or(|rs| rs.hash() != pso.rs.hash()) {
            return Err("missing or incompatible bound root signature".into());
        }
        if bound == 0 || bound != root.bound {
            return Err("bound arguments are not the compatible root image".into());
        }
        let bytes = root.argument_image().ok_or("no root argument image")?;
        let (buffer, offset) = ring
            .ok_or("no upload ring")?
            .lock()
            .unwrap()
            .capture_source(root.bound, bytes.len())
            .ok_or("cannot identify the uploaded root image")?;
        let mut graph = Graph {
            recorder,
            catalog: &catalog,
            heaps,
            ids: HashMap::new(),
            heap_ids: HashMap::new(),
            addresses: OnceLock::new(),
            views: OnceLock::new(),
            untracked_array_uav: false,
            untracked_slice_srvs: HashSet::new(),
            images: vec![],
            backing: vec![],
            checks: vec![Check {
                buffer,
                offset,
                expected: bytes.to_vec(),
                label: "root image".into(),
                slot: None,
            }],
        };
        let rts0 = pso.rs.desc().to_rts0();
        let layout = pso.rs.layout();
        let mut normalized = bytes.to_vec();
        for param in &layout.parameters {
            if !matches!(param.kind, RootParameterLayoutKind::Constants { .. }) {
                let off = param.offset as usize;
                normalized[off..off + 8].fill(0);
            }
        }
        if let Some(t) = layout.static_samplers {
            let off = t.offset as usize;
            if Some(word(bytes, off)) != binding::static_sampler_table(&pso.rs)? {
                return Err("unknown static sampler table".into());
            }
            normalized[off..off + 8].fill(0);
        }
        let address = |i: usize| word(bytes, layout.parameters[i].offset as usize);
        let mut bindings = vec![];
        let (slots, selection) = if let Some(request) = &recorder.subset {
            let ranges = plan::ranges(&p.dxil, &rts0)?;
            let keep = request.resolve(&ranges, &p.dxil, &pso.rs, |slot, parameter| {
                graph.location(address(parameter), slot, slot.count).map(|(i, _)| i)
            })?;
            let slots = plan::expand(&ranges, |slot, _| Ok(keep.omitted(slot).unwrap_or(1)))?;
            (slots, Some(keep))
        } else {
            (binding_plan(&p.dxil, &rts0)?, None)
        };
        for &slot in &slots {
            let b = match slot.source {
                Source::Constants(_) | Source::StaticSampler(_) => Binding::Embedded,
                Source::Root(i) => {
                    let (resource, offset) =
                        graph.address(address(i)).map_err(|e| format!("{slot:?}: {e}"))?;
                    Binding::Root { resource, offset }
                }
                Source::Table { parameter, .. } => {
                    let omitted = selection.as_ref().and_then(|s| s.omitted(slot));
                    graph.table(address(parameter), slot, omitted).map_err(|e| format!("{slot:?}: {e}"))?
                }
            };
            bindings.push(b);
        }
        axis::classify_nulls(&p.dxil, &pso.rs, pso.threadgroup, groups, &slots, &mut bindings);
        let identity = Identity {
            recipe: p.key,
            shader: pso.shader.key,
            device_key: key.device_key.ok_or("unknown device key")?,
            device: dxil_metal::pso_cache::device_identity(&device().ok_or("no Metal device")?.dev),
            pin_tg: v.pin_tg,
            immutable: v.immut_opt,
            scheduling: p.scheduling,
            specialization_generation: v.tbuf_spec_gen,
            dispatch_index: recorder.index,
        };
        let snapshot = Snapshot {
            identity,
            dxil: p.dxil,
            root_signature: rts0,
            kernel: Kernel::from_compiled(&pso.shader, (v.tbuf_read_mask, v.tbuf_write_mask))?,
            groups,
            root: normalized,
            bindings,
            resources: graph.images,
        };
        // A conditional exception is provisional until the GPU has copied
        // the predicate bytes. write_new runs full validation before saving.
        let (pending, axis) = snapshot.validate_metadata()?;
        if axis {
            report(log::Level::Info, format_args!(
                "retained original fixed SRV entries excluded by the direct grid. Replay requires the recorded kernel or its checked native build"
            ));
        }
        if let Some(proof) = pending {
            if proof.projects_cube {
                report(log::Level::Warn, format_args!(
                    "observing an existing cube/array dimension mismatch. Captured outputs are observations only. Replay requires the checked native view of the six faces"
                ));
            }
            if !proof.projected_slices.is_empty() {
                if proof.projected_slices.iter().any(|&i| {
                    matches!(&snapshot.bindings[i], Binding::Table { index, .. }
                        if graph.untracked_slice_srvs.contains(index))
                }) {
                    return Err("projected slice capture requires the original tracked 2D or array SRV write".into());
                }
                report(log::Level::Warn, format_args!(
                    "observing a 2D/array SRV dimension mismatch. Captured outputs are observations only. Replay requires the checked native view of the selected image"
                ));
            }
        }
        let projected = snapshot.requires_array_uav_projection()?;
        if (projected || snapshot.null_texture_uavs() != 0) && graph.untracked_array_uav {
            return Err("array UAV capture requires original tracked writes for every member".into());
        }
        if projected {
            report(log::Level::Warn, format_args!(
                "observing a 2D/array UAV dimension mismatch. Captured outputs are observations only. Replay requires checked native array views"
            ));
        }
        if selection.is_some() {
            report(
                log::Level::Info,
                format_args!(
                    "texture subset omitted_texture_slots={} unwritten_texture_slots={} retained_resources={}",
                    snapshot.omitted_texture_slots(),
                    snapshot.unwritten_texture_slots(),
                    snapshot.resources.len()
                ),
            );
        }
        let copies = Copies::new(graph.backing, &snapshot, graph.checks)?;
        Ok((snapshot, copies))
    };
    match prepare() {
        Ok((snapshot, copies)) => {
            let copies = Arc::new(copies);
            submission::attach(cb, recorder, snapshot, copies.clone());
            copies.start(cb, e);
            Some(copies)
        }
        Err(err) => {
            recorder.complete(Err(err));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_groups_are_exact_positive_decimal_counts() {
        assert_eq!(parse_groups("1,23,004").unwrap(), [1, 23, 4]);
        for bad in [
            "", "1", "1,2", "1,2,3,4", "1,,3", "1,2,", "0,2,3", "1,+2,3", "1,2,-3",
            "1, 2,3", "1,2,4294967296",
        ] {
            assert!(parse_groups(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn address_ownership_changes_at_exact_half_open_boundaries() {
        let map = addresses([(0, 0, 1000), (1, 10, 20), (2, 15, 5), (3, 30, 1), (4, u64::MAX, 1)]);
        assert_eq!(
            map.into_iter().collect::<Vec<_>>(),
            [
                (10, Owner::One(1)),
                (15, Owner::Aliased),
                (20, Owner::One(1)),
                (30, Owner::One(3)),
                (31, Owner::None),
                (u64::MAX, Owner::One(4)),
            ]
        );
    }

    #[test]
    fn a_capture_trigger_waits_for_a_file_then_stays_active() {
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("dispatch-trigger-{}-{id}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let marker = dir.join("ready");
        let mut c = Catalog {
            trigger: Some(dir.clone()),
            ..Catalog::default()
        };
        assert!(c.triggered().unwrap_err().contains("regular file"));
        c.trigger = Some(marker.clone());
        assert!(!c.triggered().unwrap());
        std::fs::write(&marker, b"").unwrap();
        assert!(c.triggered().unwrap());
        std::fs::remove_file(marker).unwrap();
        std::fs::remove_dir(dir).unwrap();
        assert!(c.triggered().unwrap());
    }

    #[test]
    fn sampler_identity_ignores_only_inactive_fields() {
        let mut a = [0; 13];
        a[1..4].fill(3);
        let mut b = a;
        b[5..11].fill(1);
        assert_eq!(resolve_sampler([b, a].into_iter()), Some(a));
        for (filter, border) in [(0x40, false), (0x80, false), (0, true)] {
            let mut keys = [a, b];
            for k in &mut keys {
                k[0] = filter;
                if border {
                    k[1] = 4;
                }
            }
            assert!(resolve_sampler(keys.into_iter()).is_none());
        }
        b[11] = 1;
        assert!(resolve_sampler([a, b].into_iter()).is_none());
    }

    #[test]
    fn view_identity_omits_union_padding_but_keeps_stride_and_range() {
        let mut bytes = [0x79; 40];
        bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
        let Some(ViewDesc::Explicit(words)) = ViewDesc::from_d3d(false, Some(&bytes)) else { panic!() };
        assert_eq!((words[3], words[9]), (0, 0));
        assert_eq!(words[4..9], [0x79797979; 5]);
        bytes[4..8].copy_from_slice(&8u32.to_le_bytes());
        let Some(ViewDesc::Explicit(words)) = ViewDesc::from_d3d(true, Some(&bytes)) else { panic!() };
        assert_eq!(words[2..5], [0x79797979; 3]);
        assert_eq!(words[5..], [0; 5]);
    }
}
