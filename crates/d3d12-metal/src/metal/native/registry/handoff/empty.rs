//! The placement walk always consumes the actual argument read first.
//! Defer only shader effects. Simultaneous spans, live descriptor checks,
//! pins and conservative lifetime contacts remain in force on both paths.
use super::{Activity, Check, Class, Kind, Operand, Operation, Pins, Range};
use crate::metal::native::empty::Arguments;
use std::sync::Arc;

pub(super) struct Staged {
    args: Arc<Arguments>,
    pub(super) ranges: Vec<Range>,
}

impl Pins {
    pub(in crate::metal::native) fn stage_shader_accesses(&mut self, args: &Arc<Arguments>) {
        if let Some(op) = self.dispatch.as_mut().and_then(|s| s.images.as_mut()) {
            op.candidate = true;
            op.staged = Some(Staged {
                args: args.clone(),
                ranges: Vec::new(),
            });
        }
    }
}

impl Operation {
    pub(super) fn commit_staged(&self, activity: &mut Activity) -> Result<(), String> {
        // Spans has excluded simultaneous overlap and supplied each range
        // only once. No barrier can intervene between operands of a group.
        if let Some(s) = &self.staged {
            for &r in &s.ranges {
                activity.access(r)?;
            }
        }
        Ok(())
    }

    pub(super) fn require_empty(
        &self,
        step: usize,
        group: &[Check],
        keep: &mut Pins,
    ) -> Result<(), String> {
        let [c] = self.pending.as_slice() else {
            return Err("empty dispatch requires one conflicting image".into());
        };
        let args = &self.staged.as_ref().ok_or("missing private grid")?.args;
        let Operand::IndirectRead(reg, space) = c.earlier.operand else {
            return Err("missing indirect reader".into());
        };
        let mut textures = 0;
        for check in group {
            match check.access.kind {
                Kind::Texture2d { .. } => textures += 1,
                Kind::ConstantBuffer { .. } if self.cbvs.iter().any(|(n, _)| *n == check.row) => (),
                Kind::Sampler => (),
                Kind::Structured { stride: 4 }
                    if self.list.is_some_and(|(n, view)| {
                        n == check.row && view.gpu_va != 0 && view.texture_view_id == 0
                    }) =>
                {
                    ()
                }
                _ => return Err("empty dispatch requires tracked table inputs".into()),
            }
        }
        self.require_images(textures)?;
        let b = self
            .images
            .iter()
            .find(|b| b.range == c.next)
            .ok_or("missing whole image")?;
        let check = group
            .iter()
            .find(|a| a.row == b.row)
            .ok_or("missing image binding")?;
        // Check the intact relation without consuming it. A larger
        // potential operand must also have an empty extension in Activity.
        // It acquires no bytes and needs no lifetime invalidation.
        let prior = if b.image.replaces(c.earlier.image) {
            keep.activity.covering_image(c.next)
        } else if b.image.grows_from(c.earlier.image) {
            keep.activity.growing_image(c.next)
        } else {
            None
        };
        if c.earlier.step < args.start
            || prior != Some((c.old, c.earlier))
            || keep.retained_image(c.old, c.earlier.image).is_none()
            || keep.retained_image(c.next, b.image).is_none()
            || !keep
                .dispatch
                .as_ref()
                .is_some_and(|s| s.sole_operand(b.range))
        {
            return Err(
                "empty dispatch requires an intact whole reader and one compatible image".into(),
            );
        }
        // No permission or invalidating write is needed for a command that
        // never accesses either image. Each further conflict is independent,
        // including another use of the very same indirect argument bytes.
        let binding = if check.access.class == Class::Uav {
            'u'
        } else {
            't'
        };
        let context = format!(
            "Possible whole read t{reg} space {space} at step {}, heap {:#x}, owner {:#x} overlaps owner {:#x} at step {step}, Compute {:032x} {binding}{} space {} without a matching aliasing barrier",
            c.earlier.step, c.old.heap, c.old.owner, c.next.owner, check.key, check.access.register, check.access.space,
        );
        if let Some(watch) = args.require_empty(keep, context) {
            // The complete empty contract remains installed unless both
            // adjacent operations and all publication checks qualify.
            self.consider_pair(step, c, *b, args, watch, keep);
        }
        Ok(())
    }
}
