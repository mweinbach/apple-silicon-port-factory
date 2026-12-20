//! Separate, warned compatibility decisions for opaque images.
//! Keep the original Activity error pending only for one exact, ungranted
//! predecessor. All ordinary descriptor, residency, simultaneous and later
//! ordered checks still run. No state transition creates an alias grant.
use super::super::tiles::{Arguments as TileArguments, Notice};
use super::super::{handoff::Arguments, record::Check};
use super::{invalidation::Scope, Activity, Pins, Range, Resident, View};
use crate::metal::resource::U64MixHasher;
use crate::types::{dim, heap_type, resource_flags as flags, ResourceDesc};
use dxil_metal::{
    native_dxil::{Binding, ResourceKind as Kind},
    runtime::DescriptorTableEntry as Slot,
    DescriptorRangeType as Class, ShaderProducer, ShaderStage,
};
use std::{
    collections::{BTreeMap, HashMap},
    hash::BuildHasherDefault,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex, Weak,
    },
};

mod empty;
mod pair;
mod sample;
mod tiles;
mod witness;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::metal::native) struct Image {
    size: [u32; 3],
    format: u32,
    flags: u32,
    pub(super) volume: bool,
}
impl Image {
    pub(in crate::metal::native) fn new(d: ResourceDesc) -> Self {
        Self {
            size: [d.Width as u32, d.Height, d.depth()],
            format: d.Format,
            flags: d.Flags,
            volume: d.Dimension == dim::TEXTURE3D,
        }
    }

    pub(super) fn clear_size(self, format: u32) -> Option<[u32; 2]> {
        (!self.volume
            && self.format == format
            && matches!(format, 10 | 26)
            && self.size[2] == 1
            && self.flags == (flags::ALLOW_RENDER_TARGET | flags::ALLOW_UNORDERED_ACCESS))
            .then_some([self.size[0], self.size[1]])
    }

    // These images cannot participate in the compute or requested-clear
    // rules. Only an observed render write can invalidate a returning Load.
    pub(in crate::metal::native) fn render_size(self) -> Option<[u32; 2]> {
        (!self.volume
            && self.format == 54
            && self.size[2] == 1
            && self.flags == flags::ALLOW_RENDER_TARGET)
            .then_some([self.size[0], self.size[1]])
    }

    pub(super) fn replaces(self, old: Self) -> bool {
        let expected = if self.volume {
            flags::ALLOW_UNORDERED_ACCESS
        } else {
            flags::ALLOW_UNORDERED_ACCESS | flags::ALLOW_RENDER_TARGET
        };
        self.volume == old.volume
            && self.size != old.size
            && self.size.iter().zip(old.size).all(|(&new, old)| new <= old)
            && self.format == old.format
            && self.flags == expected && old.flags == expected
            // Whole, directly shader-writable float color or R8_UNORM.
            && matches!(self.format, 10 | 26 | 34 | 54 | 61)
    }

    // The format, flags and dimensionality tests are symmetric. Reverse
    // only the strict componentwise extent comparison for growth.
    pub(super) fn grows_from(self, old: Self) -> bool {
        old.replaces(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Earlier {
    step: usize,
    image: Image,
    operand: Operand,
}

// These are possible uses of intact allocations. Neither an indirect
// operand nor this short-lived link is evidence of a completed write.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Operand {
    Read,
    Write,
    IndirectRead(u32, u32),
    IndirectWrite(u32, u32),
}

#[derive(Clone, Copy)]
struct Bound {
    row: usize,
    range: Range,
    image: Image,
    write: bool,
    texture: u64,
}

struct Conflict {
    next: Range,
    old: Range,
    earlier: Earlier,
    error: String,
}

#[derive(Default)]
pub(super) struct Operation {
    candidate: bool,
    indirect: bool,
    sampled: bool,
    list: Option<(usize, Slot)>,
    pub(super) first: HashMap<usize, bool, BuildHasherDefault<U64MixHasher>>,
    images: Vec<Bound>,
    cbvs: Vec<(usize, Slot)>,
    writers: HashMap<usize, Earlier, BuildHasherDefault<U64MixHasher>>,
    pending: Vec<Conflict>,
    staged: Option<empty::Staged>,
}
impl Operation {
    // Spans has already inserted this allocation, including its whole
    // simultaneous range. No two different owners can enter here together
    // for any of these bytes. Preserve the ordinary error for every decline.
    pub(super) fn access(&mut self, activity: &mut Activity, r: Range) -> Result<(), String> {
        let prior = self
            .candidate
            .then(|| {
                activity
                    .covering_image(r)
                    .or_else(|| activity.growing_image(r))
            })
            .flatten()
            .filter(|(_, e)| match e.operand {
                Operand::Read | Operand::Write => !self.indirect && !self.sampled,
                Operand::IndirectRead(..) => self.indirect || self.sampled,
                Operand::IndirectWrite(..) => self.sampled,
            });
        let result = match &mut self.staged {
            Some(s) => {
                s.ranges.push(r);
                activity.check_access(r)
            }
            None => activity.access(r),
        };
        match (result, prior) {
            (Ok(()), Some((old, e)))
                if old == r && matches!(e.operand, Operand::Write | Operand::IndirectWrite(..)) =>
            {
                self.writers.insert(old.owner, e);
                Ok(())
            }
            (Err(error), Some((old, earlier)))
                if old.owner != r.owner
                    && matches!(earlier.operand, Operand::Read | Operand::IndirectRead(..)) =>
            {
                self.pending.push(Conflict {
                    next: r,
                    old,
                    earlier,
                    error,
                });
                Ok(())
            }
            (result, _) => result,
        }
    }

    fn declined(&self, group: &[Check], why: String) -> String {
        let Some(first) = self.pending.first() else {
            return why;
        };
        let reason = format!("{} (image handoff declined: {why})", first.error);
        match self
            .images
            .iter()
            .find(|b| b.range == first.next)
            .and_then(|b| group.iter().find(|c| c.row == b.row))
        {
            Some(check) => check.diagnostic(reason),
            None => format!("native descriptor admission: {reason}"),
        }
    }

    fn distinct_images(
        &self,
        rows: &[dxil_metal::native_dxil::ResourceAccess],
    ) -> Result<(), String> {
        // Require ordinary, positively identified views even for inputs
        // a different, guarded rendering path could legally omit.
        let textures = rows
            .iter()
            .filter(|r| r.kind.texture_component().is_some())
            .count();
        self.require_images(textures)
    }

    fn require_images(&self, textures: usize) -> Result<(), String> {
        if self.images.len() != textures
            || self.images.iter().enumerate().any(|(n, b)| {
                self.images[..n]
                    .iter()
                    .any(|a| a.range.owner == b.range.owner || a.row == b.row)
            })
        {
            return Err("requires distinct tracked whole image bindings".into());
        }
        Ok(())
    }

    fn qualify(&self, args: &Arc<Arguments>, keep: &mut Pins) -> Result<(), String> {
        let rows = args.proof.bindings();
        self.distinct_images(rows)?;
        let stores = args.proof.stores();
        // Do not introduce an initialization solely for a branch that
        // might never execute. Require a definite store to an independently
        // qualified conflicting owner in this dispatch. A conditional sibling
        // consumes its old allocation even if all its stores are skipped.
        let mut definite = false;
        for s in stores {
            let b = self
                .images
                .iter()
                .find(|b| b.row == s.destination)
                .ok_or("missing whole image destination")?;
            if !b.write || (0..3).any(|i| b.image.size[i] > args.extent[i]) {
                return Err("dispatch does not cover the whole destination".into());
            }
            definite |= s.unconditional && self.pending.iter().any(|c| c.next == b.range);
        }
        if !definite {
            return Err("no unconditional store to a conflicting destination".into());
        }
        let mut words = [0; 3];
        for (axis, offset) in args.proof.offsets().into_iter().enumerate() {
            if let Some(offset) = offset {
                let (_, slot) = self
                    .cbvs
                    .iter()
                    .find(|(n, _)| *n == offset.row)
                    .ok_or("missing tracked image origin CBV")?;
                let byte = u64::from(offset.byte);
                if byte + 4 > slot.metadata || slot.gpu_va % 4 != 0 {
                    return Err("image origin word outside aligned CBV".into());
                }
                words[axis] = slot
                    .gpu_va
                    .checked_add(byte)
                    .ok_or("image origin address overflow")?;
            }
        }
        for c in &self.pending {
            let b = self
                .images
                .iter()
                .find(|b| b.range == c.next && b.write)
                .ok_or("conflict is not a whole write-only destination")?;
            let grows = b.image.grows_from(c.earlier.image) && c.next.hi >= c.old.hi;
            if self.first.get(&c.next.owner) != Some(&true)
                || !(grows || (b.image.replaces(c.earlier.image) && c.next.hi <= c.old.hi))
            {
                return Err(
                    "requires first use of a smaller compatible owner or a qualified larger one"
                        .into(),
                );
            }
            let (n, store) = stores
                .iter()
                .enumerate()
                .find(|(_, s)| s.destination == b.row)
                .ok_or("missing verified store")?;
            // The operation that could read the old image must also have
            // produced an input that is still active. Volumes require the
            // exact load feeding this store. A 2D shader may filter and
            // combine several inputs. Its initialization is independent.
            let linked = self.images.iter().find(|input| {
                !input.write
                    && store.volume_source.is_none_or(|r| {
                        r == input.row
                            && input.image.size == b.image.size
                            && input.image.format == b.image.format
                    })
                    && self
                        .writers
                        .get(&input.range.owner)
                        .is_some_and(|w| w.step == c.earlier.step && w.image == input.image)
            });
            let input = linked.ok_or("no still-active input from the preceding possible reader")?;
            // A previously submitted color target needs independent
            // invalidation. Publication rechecks after the final operand.
            let submitted = keep.allocations[&c.next.owner]
                .submitted
                .load(Ordering::Acquire);
            let action = if b.image.volume {
                if store.volume_source.is_none() || !store.unconditional {
                    return Err("volume lacks an independent full store".into());
                }
                if words == [0; 3] {
                    "full volume overwrite"
                } else {
                    "full volume overwrite subject to GPU zero-origin check"
                }
            } else {
                args.discard(n, b.texture, b.image.size)?;
                if store.unconditional {
                    "render-target initialization to transparent black before full stores"
                } else if submitted {
                    args.require_store(n)?;
                    "render-target discard to transparent black subject to GPU confirmation of a store. Unwritten texels are undefined in the source and may differ"
                } else {
                    "fresh render-target discard to transparent black. This consumes the previous alias even if all conditional stores skip. Unwritten texels are undefined in the source and may differ"
                }
            };
            // A reused smaller volume has the same full overwrite
            // requirement as growth. Still consume only the smaller
            // interval below. A racing first use fails the ordinary
            // freshness check if we did not request history here.
            if grows || (b.image.volume && submitted) {
                keep.require_resize(
                    c.old,
                    c.earlier.image,
                    c.next,
                    b.image,
                    input.range,
                    submitted,
                )?;
            } else if submitted {
                keep.require_image_history(
                    c.old,
                    c.earlier.image,
                    c.next,
                    b.image,
                    Scope::Ordinary,
                )?;
            } else {
                keep.handoffs.required.push(c.next.owner);
            }
            if grows {
                keep.activity.grow_image(c.old, c.next, c.earlier)?;
            } else {
                keep.activity.initialize_image(c.old, c.next, c.earlier)?;
            }
            let r = &rows[b.row];
            keep.handoff_warnings.push(format!(
                "compatibility placed image handoff without a D3D aliasing barrier. Possible SRV read at step {}, heap {:#x}, owner {:#x} [{:#x},{:#x}) {:?} to owner {:#x} [{:#x},{:#x}) {:?}, DXGI {}, u{} space {}. Metal orders both aliases. No contents inherited. {action}",
                c.earlier.step, b.range.heap, c.old.owner, c.old.lo, c.old.hi, c.earlier.image.size,
                b.range.owner, b.range.lo, b.range.hi, b.image.size, b.image.format, r.register, r.space));
        }
        if stores[0].volume_source.is_some() {
            args.guard(words, keep)?;
        }
        Ok(())
    }
}

impl Pins {
    pub(in crate::metal::native) fn begin_image_list(&mut self, pairs: bool) {
        self.handoffs.pair.begin_list(pairs);
        self.activity.begin_list();
    }

    pub(in crate::metal::native) fn tracks_images(
        group: &[Check],
        exclude_mip: bool,
        indirect: bool,
    ) -> bool {
        group.iter().all(|c| {
            let a = &c.access;
            c.producer == ShaderProducer::NativeDxil
                && c.stage == ShaderStage::Compute
                && matches!(a.binding, Binding::Table { .. })
                && c.known_index
                && a.count == Some(1)
                && a.index_value.is_none()
                && a.root_index.is_none()
                && !a.nonuniform
                && !a.atomic
                && !a.counter
                && !a.globally_coherent
                && !a.guarded_index()
                // Except for the separate full-store proof, an unrelated
                // mip row can never supply either endpoint.
                && (a.mip_guard.is_none() || (!exclude_mip && a.class == Class::Srv))
                && c.axis == super::super::axis::Use::Ordinary
                && (matches!(
                    a.kind,
                    Kind::Sampler
                        | Kind::ConstantBuffer { .. }
                        | Kind::Texture2d { .. }
                        | Kind::Texture2dArray { .. }
                        | Kind::Texture3d { .. }
                ) || (indirect && a.class == Class::Srv && a.read && !a.write
                    && matches!(a.kind, Kind::Structured { stride: 4 })))
        }) && group
            .iter()
            .any(|c| c.access.class == Class::Srv && c.access.read)
            && group
                .iter()
                .any(|c| c.access.class == Class::Uav && c.access.write)
    }

    pub(in crate::metal::native) fn begin_images(
        &mut self,
        group: &[Check],
        candidate: bool,
        indirect: bool,
        sampled: bool,
    ) {
        let Some(spans) = &mut self.dispatch else {
            return;
        };
        if Self::tracks_images(group, candidate && !sampled, indirect) {
            spans.images = Some(Box::new(Operation {
                candidate,
                indirect,
                sampled,
                ..Default::default()
            }));
        }
    }

    pub(in crate::metal::native) fn image_cbv(
        &mut self,
        c: &Check,
        slot: Slot,
        tracked: impl FnOnce() -> bool,
    ) {
        if let Some(op) = self.dispatch.as_mut().and_then(|s| s.images.as_mut()) {
            if op.candidate && tracked() {
                op.cbvs.push((c.row, slot));
            }
        }
    }

    pub(in crate::metal::native) fn image_view(
        &mut self,
        c: &Check,
        owner: &Arc<Resident>,
        view: &View,
        source: Slot,
    ) {
        let Some(op) = self.dispatch.as_mut().and_then(|s| s.images.as_mut()) else {
            return;
        };
        if c.access.mip_guard.is_some() && !op.sampled {
            return;
        }
        if op.indirect && op.candidate && matches!(view, View::Structured(4)) {
            op.list = Some((c.row, source));
            return;
        }
        let View::Texture {
            whole_image: Some(image),
            depth: false,
            ..
        } = view
        else {
            return;
        };
        let Some(p) = owner.placement.as_ref() else {
            return;
        };
        // Only ordinary private DEFAULT heaps. The three allowed heap
        // flags restrict the placement classes (deny buffers, RT/DS or
        // non-RT/DS). In particular, exclude shared and cross-adapter data.
        if p.heap.desc.Properties.Type != heap_type::DEFAULT
            || p.heap.desc.Flags & !(0x4 | 0x40 | 0x80) != 0
        {
            return;
        }
        let a = &c.access;
        let write = match (a.class, a.read, a.write) {
            (Class::Srv, true, false) if a.sampled || a.texel_load => false,
            (Class::Uav, false, true) => true,
            _ => return,
        };
        op.images.push(Bound {
            row: c.row,
            range: p.range(Arc::as_ptr(owner) as usize),
            image: *image,
            write,
            texture: source.texture_view_id,
        });
    }

    pub(in crate::metal::native) fn finish_images(
        &mut self,
        step: usize,
        args: Option<&Arc<Arguments>>,
        tiles: Option<&Arc<TileArguments>>,
        group: &[Check],
        original_sample: bool,
    ) -> Result<(), String> {
        let Some(op) = self.dispatch.as_mut().and_then(|s| s.images.take()) else {
            return Ok(());
        };
        self.handoffs.pair.check_links(&op);
        if let Some(args) = args {
            op.prepare_witness(args, self);
        }
        if op.sampled {
            let args = args.ok_or("missing fixed-level store proof")?;
            op.finish_sample(args, original_sample, self)
                .map_err(|why| op.declined(group, why))?;
        } else if !op.pending.is_empty() {
            // A guarded tile or suppressed grid is not an ordinary reader
            // for a subsequent clear, even if its other bindings are exact.
            if op.indirect {
                self.exclude_indirect_color();
            }
            let result = match (op.indirect, args, tiles) {
                (false, Some(args), None) => op.qualify(args, self),
                (true, None, Some(tiles)) => op.qualify_tiles(tiles, self),
                (true, None, None) if op.staged.is_some() => op.require_empty(step, group, self),
                _ => Err("missing ordered image arguments".into()),
            };
            result.map_err(|why| op.declined(group, why))?;
            if op.staged.is_some() {
                // The argument read is already recorded. No shader operand
                // may change ownership, spend a grant or become evidence.
                return Ok(());
            }
        }
        if op.indirect {
            op.commit_staged(&mut self.activity)?;
            self.remember_indirect(step, group, &op, original_sample);
            self.save_pair_inputs(step);
            return Ok(());
        }
        // Only actual, nonempty direct dispatches can get here with a
        // checked store plan. Record even an ordinary non-conflicting
        // write. Successful Metal completion must still confirm it.
        if let Some(args) = args.filter(|_| !op.sampled) {
            for (n, store) in args.proof.stores().iter().enumerate() {
                let Some(b) = op
                    .images
                    .iter()
                    .find(|b| b.row == store.destination && b.write)
                else {
                    continue;
                };
                if b.image.volume || (0..3).any(|i| args.extent[i] < b.image.size[i]) {
                    continue;
                }
                if store.unconditional {
                    self.record_store(b.range, b.image, None);
                } else if let Some(witness) = args.store_witness(n) {
                    self.record_store(b.range, b.image, Some(witness));
                }
            }
        }
        for b in &op.images {
            // Keep mip-guarded inputs out of all direct-to-direct proofs.
            if op.sampled && !b.write {
                continue;
            }
            self.activity.remember(
                b.range,
                Earlier {
                    step,
                    image: b.image,
                    operand: if b.write {
                        Operand::Write
                    } else {
                        Operand::Read
                    },
                },
            );
        }
        Ok(())
    }
}

// All queues publish *after* every fallible validation and event allocation.
// Count even conservatively reached owners and named endpoints. A fresh
// owner must also be reserved until its GPU work completes. Otherwise a
// different queue could be admitted later but execute first behind a wait.
// Only subsequent work already ordered on this queue can share that owner.
pub(super) type QueueId = Arc<Mutex<Option<String>>>;
struct Reservation {
    queue: Option<QueueId>,
    enqueued: AtomicBool,
    complete: AtomicBool,
}
#[derive(Default)]
pub(super) struct Publication {
    pub(super) required: Vec<usize>,
    // Whole intervals requiring the shared placement completion check.
    pub(super) protected: Vec<Range>,
    reservation: Option<Arc<Reservation>>,
    pair: pair::Pending,
}
impl Pins {
    pub(in crate::metal::native) fn has_handoffs(&self) -> bool {
        !self.handoffs.required.is_empty() || !self.resizes.is_empty()
    }
    pub(in crate::metal::native) fn publish_placements(
        &mut self,
        queue: Option<&QueueId>,
        gate: &mut Option<Arc<crate::metal::fence::Fence>>,
        complete: bool,
        live: Option<&super::Registry>,
    ) -> Result<impl FnOnce(bool) + Send + 'static + use<>, String> {
        static RESERVED: Mutex<BTreeMap<usize, Weak<Reservation>>> = Mutex::new(BTreeMap::new());
        static RESERVED_COUNT: AtomicUsize = AtomicUsize::new(0);
        let fast_empty = super::compat_relaxed_placements()
            && !self.has_handoffs()
            && self.loads.is_empty()
            && self.depth.is_empty()
            && self.invalidations.is_empty()
            && self.pair_notices.is_empty()
            && RESERVED_COUNT.load(Ordering::Acquire) == 0;
        let (reservation, outcome, notices) = if fast_empty {
            (None, None, Vec::new())
        } else {
        let mut active = RESERVED.lock().unwrap();
        // Resolve ordered depth contacts and pin any additional parents
        // before checking every reservation. Publish only after all checks.
        self.invalidations.incomplete = !complete || self.depth.opaque;
        let reserved = |id| {
            active
                .get(&id)
                .and_then(Weak::upgrade)
                .is_some_and(|r| !r.complete.load(Ordering::Acquire))
        };
        self.select_siblings(queue, live, reserved);
        // prepare_depth consumes the ordered contacts across the Execute.
        self.check_loads()?;
        let depth = self.prepare_depth(queue, live, reserved)?;
        if self.depth_watched() {
            if !complete {
                return Err(
                    "protected placements require a fully tracked native submission".into(),
                );
            }
            if gate.is_none() {
                *gate = Some(Arc::new(
                    crate::metal::fence::Fence::new(0)
                        .ok_or("native placement completion event allocation failed")?,
                ));
            }
        }
        active.retain(|_, weak| {
            weak.upgrade()
                .is_some_and(|r| !r.complete.load(Ordering::Acquire))
        });
        RESERVED_COUNT.store(active.len(), Ordering::Release);
        self.check_resizes(queue, live, |id| active.contains_key(&id))?;
        for (&id, weak) in active.iter() {
            if !self.allocations.contains_key(&id) {
                continue;
            }
            if let Some(r) = weak.upgrade() {
                let ordered = queue
                    .zip(r.queue.as_ref())
                    .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
                    && r.enqueued.load(Ordering::Acquire);
                if !ordered && !r.complete.load(Ordering::Acquire) {
                    return Err(format!(
                        "placed image {id:#x} is reserved by an unordered submission"
                    ));
                }
            }
        }
        if self.has_handoffs() {
            for id in &self.handoffs.required {
                let owner = self
                    .allocations
                    .get(id)
                    .ok_or("placed image was not pinned")?;
                if let Some(warning) =
                    self.invalidations
                        .check(*id, owner.submitted.load(Ordering::Relaxed), queue)?
                {
                    // An indirect transfer may still be suppressed by
                    // the GPU. Report both facts together only on success.
                    let tile = self.tile_warnings.iter().find(|(key, _)| key == id);
                    let after_success = self.invalidations.after_success(*id);
                    if after_success.is_some() && (tile.is_none() || !self.depth_watched()) {
                        return Err("missing protected tiled placement report".into());
                    }
                    if let Some((_, notice)) = tile {
                        notice
                            .set(Notice {
                                history: warning,
                                after_success,
                            })
                            .map_err(|_| "duplicate tiled transfer")?;
                    } else {
                        self.handoff_warnings.push(warning);
                    }
                }
            }
            self.prepare_loads()?;
            let lease = Arc::new(Reservation {
                queue: queue.cloned(),
                enqueued: AtomicBool::new(false),
                complete: AtomicBool::new(false),
            });
            for id in self
                .handoffs
                .required
                .iter()
                .copied()
                .chain(self.invalidations.predecessors())
                .chain(
                    self.resizes
                        .iter()
                        .flat_map(|g| [g.before.owner, g.after.owner]),
                )
            {
                active.insert(id, Arc::downgrade(&lease));
            }
            RESERVED_COUNT.store(active.len(), Ordering::Release);
            self.handoffs.reservation = Some(lease);
        }
        if let Some(depth) = depth {
            depth.publish();
        }
        self.invalidations
            .publish(self.allocations.values(), queue, gate.is_some());
        for owner in self.allocations.values().filter(|r| r.placement.is_some()) {
            owner.submitted.store(true, Ordering::Relaxed);
        }
        // Observed queues release only after all diagnostics are delivered.
        // Synchronous private timing instead drops its Hold on completion.
        (
            self.handoffs.reservation.clone(),
            Some(self.invalidations.outcome()),
            self.pair_notices.clone(),
        )
        };
        Ok(move |success| {
            if let Some(outcome) = outcome {
                outcome(success);
            }
            if success {
                for msg in notices.iter().filter_map(|n| n.get()) {
                    log::warn!(target: "d3d", "{msg}");
                }
            }
            if let Some(r) = reservation {
                r.complete.store(true, Ordering::Release);
            }
        })
    }
    pub(in crate::metal::native) fn enqueued(&self) {
        self.depth_enqueued();
        self.invalidations.enqueued();
        if let Some(r) = &self.handoffs.reservation {
            r.enqueued.store(true, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_growth_rechecks_the_prefix_and_every_extra_byte() {
        let old = Range {
            heap: 1,
            lo: 4,
            hi: 12,
            owner: 1,
        };
        let new = Range {
            hi: 24,
            owner: 2,
            ..old
        };
        let e = Earlier {
            step: 2,
            image: Image {
                size: [4, 3, 2],
                format: 26,
                flags: 4,
                volume: true,
            },
            operand: Operand::Read,
        };
        let start = || {
            let mut a = Activity::default();
            a.access(old).unwrap();
            a.remember(old, e);
            assert_eq!(a.growing_image(new), Some((old, e)));
            // Indirect, empty and fixed-level proofs still need containment.
            assert_eq!(a.covering_image(new), None);
            a
        };
        let end = Range {
            lo: 23,
            owner: 3,
            ..new
        };
        let neighbor = Range {
            lo: 24,
            hi: 32,
            owner: 4,
            ..new
        };
        let mut a = start();
        a.access(neighbor).unwrap();
        a.remember(neighbor, e);
        let epoch = a.barriers();
        a.grow_image(old, new, e).unwrap();
        assert!(a.barriers() > epoch);
        assert_eq!(a.earlier(neighbor), Some((neighbor.owner, e)));
        assert_eq!(a.earlier(new), None);
        assert!(a.access(old).is_err());
        assert!(a.access(end).is_err());
        a.access(new).unwrap();
        for action in 0..7 {
            let mut a = start();
            match action {
                0 => a.access(end).unwrap(),
                1 => {
                    a.access(end).unwrap();
                    // Limit the grant to the tail. Even this apparent
                    // permission must not be folded into the prefix.
                    a.barrier(
                        Some(end),
                        Some(Range {
                            owner: new.owner,
                            ..end
                        }),
                    );
                }
                2 => a.begin_list(),
                3 => a.access(old).unwrap(),
                4 => a.barrier(Some(old), Some(new)),
                5 => a.barrier(Some(Range { lo: 11, ..old }), None),
                _ => a.barrier(Some(old), Some(neighbor)),
            }
            let saved = a.clone();
            assert_eq!(a.growing_image(new), None);
            assert!(a.grow_image(old, new, e).is_err());
            assert_eq!(a, saved);
            if action == 4 {
                a.access(new).unwrap();
            }
        }
        for other in [
            Range { heap: 2, ..new },
            Range { lo: 5, ..new },
            Range { hi: 11, ..new },
        ] {
            let mut a = start();
            assert_eq!(a.growing_image(other), None);
            assert!(a.grow_image(old, other, e).is_err());
        }
    }

    #[test]
    fn image_evidence_never_outlives_its_exact_ordinary_interval() {
        let old = Range {
            heap: 1,
            lo: 4,
            hi: 12,
            owner: 1,
        };
        let new = Range { owner: 2, ..old };
        let third = Range { owner: 3, ..old };
        let other = Range { heap: 2, ..old };
        let left = Range { hi: 8, ..old };
        let right = Range { lo: 8, ..old };
        let e = Earlier {
            step: 1,
            image: Image {
                size: [2, 2, 1],
                format: 10,
                flags: 5,
                volume: false,
            },
            operand: Operand::Read,
        };
        let start = || {
            let mut a = Activity::default();
            a.access(old).unwrap();
            let epoch = a.barriers();
            a.remember(old, e);
            // A previously cached indexed set must recheck and consume
            // this record if it names old. Even a read ends the evidence.
            assert!(a.barriers() > epoch);
            assert_eq!(a.earlier(new), Some((old.owner, e)));
            assert_eq!(a.earlier(left), None);
            a
        };
        let mut a = start();
        a.access(other).unwrap();
        assert!(a.access(new).is_err());
        let epoch = a.barriers();
        a.initialized(new, old.owner, e).unwrap();
        assert!(a.barriers() > epoch);
        assert!(a.access(old).is_err());
        assert!(a.access(third).is_err());
        a.access(new).unwrap();

        let prefix = Range { hi: left.hi, ..new };
        let mut a = start();
        assert_eq!(a.covering_image(prefix), Some((old, e)));
        for outside in [Range { lo: 5, ..new }, Range { hi: 13, ..new }, other] {
            assert_eq!(a.covering_image(outside), None);
            assert!(a.initialize_image(old, outside, e).is_err());
        }
        a.initialize_image(old, prefix, e).unwrap();
        assert_eq!(a.covering_image(right), None);
        assert!(a.access(old).is_err());
        assert!(a.access(new).is_err());
        assert!(a
            .access(Range {
                owner: third.owner,
                ..right
            })
            .is_err());
        a.access(prefix).unwrap();
        a.barrier(Some(prefix), Some(old));
        a.access(old).unwrap();

        for action in 0..5 {
            let mut a = start();
            match action {
                0 => a.begin_list(),
                1 => a.access(old).unwrap(),
                2 => a.barrier(Some(old), Some(other)),
                3 => a.barrier(Some(old), Some(third)),
                _ => a.barrier(Some(left), None),
            }
            assert_eq!(a.earlier(new), None);
            assert_eq!(a.earlier(right), None);
            assert!(a.initialized(new, old.owner, e).is_err());
            assert!(a.access(new).is_err());
            if action == 3 {
                // A rejected guess leaves an actual, differently named
                // D3D grant available to precisely its intended owner.
                a.access(third).unwrap();
            }
        }
    }
}
