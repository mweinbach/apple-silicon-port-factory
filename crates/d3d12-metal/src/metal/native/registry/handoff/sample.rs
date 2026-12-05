//! A fixed-level sample followed by a definite full store. A preceding
//! indirect dispatch can be empty or skip every relevant instruction.
//! Its bindings only connect the two operations. A separate completed
//! write bounds the histories we accept. Only the current full store
//! establishes that initialization cannot change any destination texel.
use super::{Arguments, Bound, Class, Operand, Operation, Pins, Scope};

impl Operation {
    // Called after ordinary mip publication and all simultaneous checks.
    // A whole image has just mip zero. With distinct owners that level
    // is disjoint, so publication used the original view. A narrowed mip
    // or privately substituted table cannot supply either endpoint.
    pub(super) fn finish_sample(
        &self,
        args: &Arguments,
        original: bool,
        keep: &mut Pins,
    ) -> Result<(), String> {
        let (input, output) = match self.full_sample(args, original, keep) {
            Ok(pair) => pair,
            // Ordinary work that needs no exception remains legal. It
            // contributes no positive evidence when this proof is absent.
            Err(_) if self.pending.is_empty() => return Ok(()),
            Err(why) => return Err(why),
        };
        if !self.pending.is_empty() {
            self.qualify_sample(args, input, output, keep)?;
        }
        keep.record_sample_store(output.range, output.image);
        Ok(())
    }

    fn full_sample(
        &self,
        args: &Arguments,
        original: bool,
        keep: &Pins,
    ) -> Result<(&Bound, &Bound), String> {
        let rows = args.proof.bindings();
        self.distinct_images(rows)?;
        let input = self
            .images
            .iter()
            .find(|b| !b.write)
            .ok_or("missing sampled input")?;
        let output = self
            .images
            .iter()
            .find(|b| b.write)
            .ok_or("missing store destination")?;
        if !original
            || self.cbvs.len() != rows.iter().filter(|a| a.class == Class::Cbv).count()
            || ![input, output].into_iter().all(|b| {
                b.texture != 0
                    && keep.retained_image(b.range, b.image).is_some()
                    && keep
                        .dispatch
                        .as_ref()
                        .is_some_and(|s| s.sole_operand(b.range))
            })
        {
            return Err(
                "requires original, tracked whole bindings for the fixed-level sample".into(),
            );
        }
        if output.row != args.proof.stores()[0].destination
            || (0..3).any(|i| output.image.size[i] > args.extent[i])
        {
            return Err("dispatch does not cover the whole destination".into());
        }
        Ok((input, output))
    }

    fn qualify_sample(
        &self,
        args: &Arguments,
        input: &Bound,
        output: &Bound,
        keep: &mut Pins,
    ) -> Result<(), String> {
        let [c] = self.pending.as_slice() else {
            return Err("requires exactly one conflicting full store".into());
        };
        let Operand::IndirectRead(read, space) = c.earlier.operand else {
            return Err("missing possible indirect reader".into());
        };
        if c.next != output.range
            || self.first.get(&c.next.owner) != Some(&true)
            || !output.image.replaces(c.earlier.image)
            || args.sample_start.is_none_or(|start| c.earlier.step < start)
        {
            return Err(
                "requires first use of a smaller compatible owner after a tracked read".into(),
            );
        }
        // access() saved the intact, exact previous tag before the SRV
        // consumed it. An intervening use, split, grant or list boundary
        // loses that tag even if a later descriptor has the same bytes.
        let link = self
            .writers
            .get(&input.range.owner)
            .filter(|w| w.step == c.earlier.step && w.image == input.image)
            .ok_or("no still-active input from the preceding possible indirect reader")?;
        let Operand::IndirectWrite(write, write_space) = link.operand else {
            return Err("missing possible indirect output".into());
        };
        // No freshness shortcut. Recheck both histories at publication.
        // The old interval covers the incoming image and the entire suffix.
        // Protect that interval and the exact linked input in both directions
        // against overlapping, unordered submissions through diagnosis.
        keep.require_image_history(
            c.old,
            c.earlier.image,
            c.next,
            output.image,
            Scope::FullSample,
        )?;
        keep.activity.initialize_image(c.old, c.next, c.earlier)?;
        args.discard(0, output.texture, output.image.size)?;
        keep.handoffs.protected.extend([c.old, input.range]);
        let src = &args.proof.bindings()[input.row];
        let dst = &args.proof.bindings()[output.row];
        keep.handoff_warnings.push(format!(
            "compatibility placed image handoff without a D3D aliasing barrier. Possible indirect read t{read} space {space} at step {} and possible write u{write} space {write_space} to owner {:#x}, now t{} space {}. Indirect work may have skipped both. Heap {:#x}, owner {:#x} [{:#x},{:#x}) {:?} to owner {:#x} [{:#x},{:#x}) {:?}, DXGI {}, u{} space {}. A read of invalidated contents has no promised value and may affect visible results. Metal orders both aliases and initializes the destination to transparent black before the original full direct overwrite. No contents inherited",
            c.earlier.step, input.range.owner, src.register, src.space, c.old.heap,
            c.old.owner, c.old.lo, c.old.hi, c.earlier.image.size, c.next.owner,
            c.next.lo, c.next.hi, output.image.size, output.image.format, dst.register, dst.space
        ));
        Ok(())
    }
}
