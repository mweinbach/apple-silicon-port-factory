//! Borrow final publications only while one submission holds the registry
//! read lock. Each recording can see a different set of texture pool chunks.
//! Only the immutable packed bytes and fault reasons survive in GPU reports.
use super::super::{
    aliases::Exclusions,
    packed_filter::Policy,
    registry::{
        resource_heap::{IndexedRange, Read},
        BoundHeap, Generation, IndexedBlock, IndexedPlacements,
    },
};
use super::{
    pack, Aliases, Binding, Check, Directory, Location, Packed, Page, Pins, Registry, Slot, Source,
    View,
};
use dxil_metal::native_dxil::ResourceAccess;
use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    sync::Arc,
};

#[cfg(feature = "experimental-indexed-suffixes")]
mod suffix;
#[cfg(feature = "experimental-indexed-payloads")]
mod payload;

// At most one full draw's and dispatch's worth of recent ranges. Evicting
// scratch never invalidates packed bytes already referenced by a report.
const LIMIT: usize = dxil_metal::native_dxil::indexed::draw::SLOTS + 2;

#[derive(Default)]
pub(in crate::metal::native) struct Cache<'a>(Vec<Table<'a>>);

#[derive(PartialEq)]
struct Key {
    heap: BoundHeap,
    slots: IndexedRange,
    visible_chunks: usize,
    access: ResourceAccess,
    // The compiler proves a common end. Each later starting register
    // adds all of its own sample operands to the reachable suffix.
    policies: Vec<(u32, Policy)>,
}

struct Table<'a> {
    key: Key,
    page_count: usize,
    nulls: Vec<(u32, u32)>,
    // Ordered relative slots. A successful row names one distinct proven
    // publication. Holes never enter this list and never acquire a null bit.
    rows: Vec<(u32, u32)>,
    denied: Arc<Vec<(u32, &'static str)>>,
    views: Vec<(u32, Read<'a>)>,
    last: Option<Selection>,
    #[cfg(feature = "experimental-indexed-payloads")]
    retained: Option<payload::Records>,
}

#[derive(PartialEq, Eq)]
struct ProofKey(Generation, Slot, usize);

impl Hash for ProofKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Registration allocates a generation per distinct publication.
        // Equality also compares all 24 bytes. During this one scan the
        // policy index identifies the exact checks, including diagnostics.
        self.0.hash(state);
        self.2.hash(state);
    }
}

struct Selection {
    excluded: Exclusions,
    blocked: Vec<Option<IndexedBlock>>,
    packed: Arc<Packed>,
    placed: IndexedPlacements,
}

impl<'a> Cache<'a> {
    pub(super) fn get(
        &mut self,
        check: &Check,
        checks: &[Check],
        live: &'a Registry,
        aliases: &mut Aliases,
        keep: &mut Pins,
    ) -> Result<Directory, String> {
        let a = &check.access;
        // The compiler proves one directory of each kind per entry.
        // Its widest range also covers every rebased suffix.
        let consumers = checks.iter().enumerate().filter(|(_, c)| {
            c.access.guarded_index()
                && c.access.guarded_texture == a.guarded_texture
                && c.key == check.key
                && c.stage == check.stage
        });
        let Source::Table { heap, table } = &check.source else {
            if a.indexed_draw.is_some() {
                return Err("missing indexed draw table".into());
            }
            return Err("missing indexed SRV source".into());
        };
        // Always check and pin this exact recorded heap generation and
        // resolve the complete physical interval before considering reuse.
        let slots = live.indexed_range(*heap, *table, a, keep)?;
        let (location, index, count) = match (a.binding, a.count) {
            (Binding::Table { index, .. }, Some(count)) => (
                Location::Table {
                    space: a.space,
                    register: a.register,
                    index,
                },
                index,
                count,
            ),
            (Binding::Heap { index: 0 }, None) if a.guarded_heap() => {
                let slots = slots
                    .as_ref()
                    .ok_or("direct directory requires a managed heap")?;
                (Location::Heap, 0, slots.count())
            }
            _ => return Err("invalid indexed SRV extent".into()),
        };
        let packed = if let Some(slots) = slots {
            let mut policies = Vec::new();
            for (_, c) in consumers.clone().filter(|(_, c)| c.access.guarded_texture) {
                let start = c
                    .access
                    .register
                    .checked_sub(a.register)
                    .ok_or("invalid indexed texture register order")?;
                let mut policy = aliases.packed_filter.policy(c)?;
                // A private table may supply sampler metadata for an
                // ordinary sibling. It cannot promote shared heap views.
                if a.guarded_heap() {
                    policy.copy_half = false;
                }
                if policy != Policy::default() {
                    policies.push((start, policy));
                }
            }
            // Recording proved each logical mapping. These coordinates,
            // shader-local SSA number and reporting stage do not participate
            // in indexed_write or indexed_view. The sampler row numbers are
            // local to the stage too. Only forget them here, after checking
            // every original link against this operation's final samplers.
            let key = Key {
                heap: *heap,
                slots,
                visible_chunks: keep.visible_chunks,
                policies: Policy::suffixes(policies),
                access: ResourceAccess {
                    binding: if a.guarded_heap() {
                        a.binding
                    } else {
                        Binding::Table {
                            offset: 0,
                            index: 0,
                        }
                    },
                    register: 0,
                    space: 0,
                    index_value: None,
                    indexed_draw: None,
                    cube_samplers: None,
                    packed_samplers: None,
                    float16_filter: false,
                    ..a.clone()
                },
            };
            if let Some(n) = self.0.iter().position(|t| t.key == key) {
                self.0[n..].rotate_left(1);
            } else {
                #[cfg(feature = "experimental-indexed-suffixes")]
                let table = match self
                    .0
                    .iter()
                    .rev()
                    .find_map(|t| t.suffix(&key).map(|skip| (t, skip)))
                {
                    Some((t, skip)) => t.rebase(key, skip),
                    None => Table::resolve(key, live, a, count),
                };
                #[cfg(not(feature = "experimental-indexed-suffixes"))]
                let table = Table::resolve(key, live, a, count);
                if self.0.len() == LIMIT {
                    self.0.remove(0);
                }
                self.0.push(table);
            }
            Some(
                self.0
                    .last_mut()
                    .unwrap()
                    .select(check, index, aliases, keep)?,
            )
        } else {
            // Ordinary admission can itself add spans for subsequent checks.
            // An unmanaged table never gets a sparse exemption.
            for (row, c) in consumers.clone() {
                c.admit(row, live, keep, aliases)?;
            }
            None
        };
        if let Some(tables) = &mut aliases.tables {
            for (_, c) in consumers {
                tables.record_directory(c, packed.is_some())?;
            }
        }
        Ok(Directory {
            packed,
            stage: check.stage,
            kind: if a.guarded_texture { "texture" } else { "raw" },
            key: check.key,
            location,
            count,
        })
    }
}

impl<'a> Table<'a> {
    fn resolve(key: Key, live: &'a Registry, access: &ResourceAccess, count: u32) -> Self {
        let mut nulls: Vec<(u32, u32)> = Vec::new();
        let mut rows = Vec::new();
        let mut denied = Vec::new();
        let mut views = Vec::new();
        let mut proofs = HashMap::new();
        for (i, write) in live.indexed_writes(&key.slots, access) {
            let view = match write {
                Err(e) => Err(e),
                Ok(None) => {
                    if nulls.last().is_none_or(|&(page, _)| page != i / 32) {
                        nulls.push((i / 32, 0));
                    }
                    nulls.last_mut().unwrap().1 |= 1 << (i % 32);
                    continue;
                }
                Ok(Some((generation, slot))) => {
                    let n = key.policies.partition_point(|&(start, _)| start <= i);
                    *proofs
                        .entry(ProofKey(generation, slot, n))
                        .or_insert_with(|| {
                            let policy = key.policies[..n].last().map(|p| p.1).unwrap_or_default();
                            let read = live.indexed_view(
                                access,
                                generation,
                                slot,
                                key.visible_chunks,
                                policy,
                            )?;
                            views.push((i, read));
                            Ok(views.len() - 1)
                        })
                }
            };
            match view {
                Ok(n) => rows.push((i, n as u32)),
                Err(e) => denied.push((i, e)),
            }
        }
        Self {
            key,
            page_count: count.div_ceil(32) as usize,
            nulls,
            rows,
            denied: Arc::new(denied),
            views,
            last: None,
            #[cfg(feature = "experimental-indexed-payloads")]
            retained: None,
        }
    }

    fn select(
        &mut self,
        check: &Check,
        index: u32,
        aliases: &Aliases,
        keep: &mut Pins,
    ) -> Result<Arc<Packed>, String> {
        // These spans include this operation's complete ordinary operands.
        // A different output can change the decision for some or no views.
        let texture = check.access.guarded_texture;
        let excluded = if texture {
            aliases.disjoint_texture_reads()
        } else {
            aliases.disjoint_buffer_reads(check.raw_read_mode())
        };
        // Incomplete operations consult the mutable may-alias flag at
        // each binding. Never skip or coalesce those placement checks.
        let complete = keep.complete_placements();
        if !complete {
            self.last = None;
        }
        // A prior operation, barrier or different mandatory placement can
        // change a direct mask even with identical ordinary access spans.
        let direct = check.access.guarded_heap();
        if direct
            || self
                .last
                .as_ref()
                .is_none_or(|last| last.excluded != excluded)
        {
            let mut blocked = Vec::with_capacity(self.views.len());
            for &(_, read) in &self.views {
                blocked.push(match read {
                    Read::Raw(_, slot) => (!excluded.allows_buffer(
                        slot.gpu_va,
                        slot.gpu_va
                            .checked_add(slot.metadata)
                            .ok_or("raw SRV end overflow")?,
                    ))
                    .then_some(IndexedBlock::Buffer),
                    Read::Texture(owner, _, mips, slices) => {
                        (!excluded.allows_texture(Arc::as_ptr(owner) as usize, mips, slices))
                            .then_some(IndexedBlock::Texture)
                    }
                });
            }
            if direct {
                keep.exclude_volumes(&self.views, &mut blocked)?;
            }
            if let Some(last) = self.last.as_mut().filter(|last| last.blocked == blocked) {
                last.excluded = excluded;
            } else {
                #[cfg(feature = "experimental-indexed-payloads")]
                let selection = match self.retained.take().filter(|_| {
                    texture && complete && !direct && blocked.iter().all(Option::is_none)
                }) {
                    Some(records) => records.select(self, index, keep, excluded, blocked)?,
                    None => self.build(texture, index, keep, excluded, blocked)?,
                };
                #[cfg(not(feature = "experimental-indexed-payloads"))]
                let selection = self.build(texture, index, keep, excluded, blocked)?;
                let packed = selection.packed.clone();
                self.last = complete.then_some(selection);
                return Ok(packed);
            }
        }
        let last = self.last.as_mut().unwrap();
        last.placed.replay(index, keep)?;
        Ok(last.packed.clone())
    }

    fn build(
        &self,
        texture: bool,
        index: u32,
        keep: &mut Pins,
        excluded: Exclusions,
        blocked: Vec<Option<IndexedBlock>>,
    ) -> Result<Selection, String> {
        let mut pages = vec![Page::default(); self.page_count];
        for &(page, mask) in &self.nulls {
            pages[page as usize].nulls = mask;
        }
        let mut raw = Vec::new();
        let mut textures = Vec::new();
        let mut denied = self.denied.clone();
        let mut placed = IndexedPlacements::default();
        let mut seen = HashSet::new();
        if texture {
            // Only proven explicit nulls select this record.
            textures.push(Slot::NULL);
        }
        for &(i, n) in &self.rows {
            let n = n as usize;
            if let Some(reason) = blocked[n] {
                Arc::make_mut(&mut denied).push((i, reason.reason()));
                continue;
            }
            let (first, read) = self.views[n];
            let (owner, position) = match read {
                Read::Raw(owner, slot) => {
                    raw.push(View {
                        address: slot.gpu_va,
                        bytes: slot.metadata,
                    });
                    (owner, raw.len() - 1)
                }
                Read::Texture(owner, slot, ..) => {
                    textures.push(slot);
                    (owner, textures.len() - 1)
                }
            };
            // Only admitted slots participate, in first-use order. Multiple
            // views of one allocation have exactly the same placement.
            if !keep.complete_placements() {
                owner
                    .pin(keep)
                    .map_err(|e| format!("slot {}: {e}", index + i))?;
            } else if i == first && seen.insert(Arc::as_ptr(owner)) {
                placed
                    .pin(i, owner, keep)
                    .map_err(|e| format!("slot {}: {e}", index + i))?;
            }
            let page = &mut pages[(i / 32) as usize];
            if page.mask == 0 {
                page.first = position as u32;
            }
            page.mask |= 1 << (i % 32);
        }
        if !self.denied.is_empty() && denied.len() != self.denied.len() {
            Arc::make_mut(&mut denied).sort_unstable_by_key(|&(i, _)| i);
        }
        let packed = Arc::new(if texture {
            use dxil_metal::native_dxil::indexed::heap::{LIVE_READ, NULL_READ};
            let mut reads = 0;
            if textures.len() > 1 {
                reads |= LIVE_READ;
            }
            if !self.nulls.is_empty() {
                reads |= NULL_READ;
            }
            pack(&pages, &textures, denied, reads)?
        } else {
            pack(&pages, &raw, denied, 0)?
        });
        Ok(Selection {
            excluded,
            blocked,
            packed,
            placed,
        })
    }
}
