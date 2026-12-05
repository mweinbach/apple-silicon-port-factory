//! Only a complete, tracked indirect operation can supply the last possible
//! reader. A possible output may link it to a later full direct store.
use super::{Check, Class, Earlier, Kind, Operand, Operation, Pins, Scope, TileArguments};
use std::sync::Arc;

impl Check {
    pub(in crate::metal::native) fn possible_indirect_reader(&self) -> bool {
        let a = &self.access;
        a.class == Class::Srv
            && a.read
            && !a.write
            && (a.sampled || a.texel_load)
            && matches!(a.kind, Kind::Texture2d { component: 9 | 14 })
            && a.inactive.is_none()
            && a.mip_guard.is_none()
            && !a.raster_ordered
    }
}

impl Pins {
    // Do not use a guest descriptor as evidence when a private table
    // selection may replace the ID seen by the shader. Ordinary admission
    // and the ordered history still see every original operand.
    pub(in crate::metal::native) fn exclude_projected_tiles(&mut self) -> Result<(), String> {
        if let Some(op) = self.dispatch.as_mut().and_then(|s| s.images.take()) {
            if let Some(c) = op.pending.first() {
                return Err(format!("{} (projected tiled image binding)", c.error));
            }
            op.commit_staged(&mut self.activity)?;
        }
        Ok(())
    }

    pub(super) fn remember_indirect(
        &mut self,
        step: usize,
        group: &[Check],
        op: &Operation,
        trace_samples: bool,
    ) {
        let Some(spans) = &self.dispatch else { return };
        // Only original, ordinary work can supply a possible output. A
        // suppressed, guarded or projected group cannot create this link.
        let outputs = trace_samples
            && op.pending.is_empty()
            && crate::metal::native::empty::ordinary_image_bindings(group);
        for b in &op.images {
            if (b.write && !outputs) || !spans.sole_operand(b.range) {
                continue;
            }
            let Some(c) = group.iter().find(|c| c.row == b.row) else {
                continue;
            };
            if !b.write && !c.possible_indirect_reader() {
                continue;
            }
            let a = &c.access;
            self.activity.remember(
                b.range,
                Earlier {
                    step,
                    image: b.image,
                    operand: if b.write {
                        Operand::IndirectWrite(a.register, a.space)
                    } else {
                        Operand::IndirectRead(a.register, a.space)
                    },
                },
            );
        }
    }
}

impl Operation {
    pub(super) fn qualify_tiles(
        &self,
        args: &Arc<TileArguments>,
        keep: &mut Pins,
    ) -> Result<(), String> {
        let [c] = self.pending.as_slice() else {
            return Err("tiled transfer requires exactly one conflicting allocation".into());
        };
        let Operand::IndirectRead(read, space) = c.earlier.operand else {
            return Err("missing possible indirect reader".into());
        };
        let rows = args.proof.bindings();
        self.distinct_images(rows)?;
        if self.cbvs.len() != rows.iter().filter(|a| a.class == Class::Cbv).count() {
            return Err("tiled transfer requires tracked CBVs".into());
        }
        let (row, list) = self.list.ok_or("missing tracked tile list")?;
        if row != args.proof.list() || list.texture_view_id != 0 || list.metadata % 4 != 0 {
            return Err("expected the exact structured tile list".into());
        }
        let bytes = u32::try_from(list.metadata).map_err(|_| "invalid tile list extent")?;
        let b = self
            .images
            .iter()
            .find(|b| b.range == c.next && b.write)
            .ok_or("conflict is not a whole write-only image")?;
        let grows = b.image.grows_from(c.earlier.image) && c.old.hi <= c.next.hi;
        if !args.proof.destinations().contains(&b.row)
            || c.earlier.step < args.start
            || !(grows || b.image.replaces(c.earlier.image))
            || self.first.get(&b.range.owner) != Some(&true)
            || !keep
                .dispatch
                .as_ref()
                .is_some_and(|s| s.sole_operand(b.range))
        {
            return Err(
                "requires first use of one compatible, independently written tiled image".into(),
            );
        }
        // Recheck the intact interval after *all* simultaneous operands,
        // including any other output and the indirect argument. Do not
        // create a D3D grant, initialize a peer, or use direct freshness.
        if grows {
            keep.require_growth_bounds(c.old, c.earlier.image, c.next, b.image)?;
            keep.demand_invalidation(c.old, c.earlier.image, c.next, b.image, Scope::Ordinary)?;
            keep.activity.grow_image(c.old, c.next, c.earlier)?;
            // Protect the real operands through execution and diagnosis.
            // Only the conflicting image gets a discard. A possible peer
            // store preserves all of that peer's unwritten bytes.
            keep.handoffs.protected.extend(
                self.images
                    .iter()
                    .filter(|p| p.range != c.next)
                    .map(|p| p.range),
            );
        } else {
            keep.require_image_history(c.old, c.earlier.image, c.next, b.image, Scope::Ordinary)?;
            keep.require_sibling_candidate(
                c.next.owner,
                std::iter::once(c.old).chain(self.images.iter().map(|b| b.range)),
            )?;
            keep.activity.initialize_image(c.old, c.next, c.earlier)?;
        }
        let r = &rows[b.row];
        let warning = format!(
            "compatibility placed image handoff without a D3D aliasing barrier. Possible whole SRV read t{read} space {space} at step {}, heap {:#x}, owner {:#x} [{:#x},{:#x}) {:?} to previously invalidated owner {:#x} [{:#x},{:#x}) {:?}, DXGI {}, u{} space {}. Metal orders both aliases. One in-bounds tile proves a write. Discard chose transparent black for unspecified contents. Unwritten texels can affect later reads and visible results",
            c.earlier.step, b.range.heap, c.old.owner, c.old.lo, c.old.hi, c.earlier.image.size,
            b.range.owner, b.range.lo, b.range.hi, b.image.size, b.image.format, r.register, r.space);
        args.guard(
            keep,
            b.range.owner,
            list.gpu_va,
            bytes / 4,
            b.texture,
            b.image.size,
            warning,
        )
    }
}
