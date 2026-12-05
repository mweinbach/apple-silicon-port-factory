//! Resolve only exact, pinned bindings from this admission. Ordinary
//! descriptor validation and simultaneous placement checks still apply.
use super::{Arguments, Operation, Pins};
use std::sync::Arc;

impl Operation {
    pub(super) fn prepare_witness(&self, args: &Arc<Arguments>, keep: &mut Pins) {
        if args.witness_address().is_none() || self.distinct_images(args.proof.bindings()).is_err()
        {
            return;
        }
        // The compiler proved direct XY stores, a nonempty grid and one z
        // invocation. Check the actual destination contains the origin.
        if args.proof.stores().iter().any(|s| {
            !self.images.iter().any(|b| {
                b.row == s.destination
                    && b.write
                    && b.texture != 0
                    && !b.image.volume
                    && !b.image.size.contains(&0)
            })
        }) {
            return;
        }
        args.prepare_store(
            keep,
            |offset| {
                let (_, slot) = self.cbvs.iter().find(|(row, _)| *row == offset.row)?;
                let byte = u64::from(offset.byte);
                if slot.gpu_va == 0 || slot.gpu_va % 4 != 0 || byte + 4 > slot.metadata {
                    return None;
                }
                slot.gpu_va.checked_add(byte)
            },
            |row, channel| {
                let b = self.images.iter().find(|b| b.row == row && !b.write)?;
                // Only stored IEEE float channels. Exclude implicit defaults,
                // normalization, depth projections, packed and sRGB conversion.
                let channels = match b.image.format {
                    2 | 10 => 4,
                    16 | 34 => 2,
                    41 | 54 => 1,
                    _ => return None,
                };
                (channel < channels
                    && b.texture != 0
                    && !b.image.volume
                    && !b.image.size.contains(&0))
                .then_some(b.texture)
            },
        );
    }
}
