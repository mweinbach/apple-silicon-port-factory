//! Prove the absence of *all* shader accesses in a plain indirect dispatch.
//! The normal expansion kernel copies the live three words exactly once.
//! Admission chooses the copy destination. When an overlap requires zero
//! groups, even a failing nonzero grid cannot reach the original shader.
use super::{
    guarded::{Report, Shared},
    record::Check,
    registry::{self, Pins},
    tiles::pair,
    GroupKind, Input, Plan,
};
use crate::metal::{
    clear,
    indirect::{self, KernelParams, MtlComputePso},
};
use dxil_metal::{
    native_dxil::{ResourceKind as Kind, TiledStores},
    DescriptorRangeType as Class,
};
use objc2_metal::MTLBuffer;
use std::{mem::offset_of, sync::Arc};

#[repr(C)]
struct Grids {
    params: KernelParams,
    launch: [u32; 3],
    observed: [u32; 3],
}

pub(in crate::metal) struct Arguments {
    pub(super) start: usize,
    pub(super) source: u64,
    pub(super) buffer: Shared,
    pub(super) proof: Option<Arc<TiledStores>>,
}

impl Arguments {
    pub(super) fn address(&self, offset: usize) -> u64 {
        self.buffer.0.gpuAddress() + offset as u64
    }

    fn record(&self) -> *mut Grids {
        debug_assert!(self.proof.is_none());
        self.buffer.0.contents().cast::<Grids>().as_ptr()
    }

    fn copy_to(&self, offset: usize) {
        // Only the current admission owns this private record. Reset both
        // slots on every attempt. A missing or partial copy cannot prove zero.
        let record = Grids {
            params: KernelParams {
                args: self.source,
                args_out: self.address(offset),
                stride: 12,
                max_count: 1,
                work_size: 12,
                out_stride: 12,
                ..Default::default()
            },
            launch: [0; 3],
            observed: [u32::MAX; 3],
        };
        unsafe { self.record().write(record) };
    }

    pub(super) fn ordinary(
        self: &Arc<Self>,
        inputs: &[Input],
        keep: &mut Pins,
    ) -> Result<(), String> {
        if !matches!(inputs, [Input::Buffer(_, address, 12)] if address.va() == self.source) {
            return Err("plain dispatch lost its recorded grid".into());
        }
        if self.proof.is_some() {
            self.forward_pair();
        } else {
            self.copy_to(offset_of!(Grids, launch));
        }
        keep.empty_arguments.push(self.clone());
        Ok(())
    }

    pub(super) fn require_empty(
        self: &Arc<Self>,
        keep: &mut Pins,
        context: String,
    ) -> Option<Arc<pair::Watch>> {
        if self.proof.is_some() {
            return Some(self.watch_pair(keep, context));
        }
        self.copy_to(offset_of!(Grids, observed));
        keep.reports.push(Box::new(Empty {
            args: self.clone(),
            context,
        }));
        None
    }
}

struct Empty {
    args: Arc<Arguments>,
    context: String,
}

pub(super) fn no_groups(grid: [u32; 3]) -> bool {
    grid.contains(&0) && grid.iter().all(|&n| n <= 65535)
}

impl Report for Empty {
    fn check(&self) -> Result<(), String> {
        // Ordered completion reads the private copy, never guest bytes that
        // a subsequent command could already have overwritten.
        let p = unsafe { self.args.record().read() };
        let context = &self.context;
        let source = self.args.source;
        if p.params.args != source
            || p.params.args_out != self.args.address(offset_of!(Grids, observed))
            || p.launch != [0; 3]
            || !no_groups(p.observed)
        {
            return Err(format!(
                "{context}. Required an empty GPU dispatch at {source:#x}, observed {:?}, launch {:?}",
                p.observed, p.launch
            ));
        }
        log::warn!(target: "d3d",
            "compatibility placed image overlap. {context}. GPU grid {:?} at {source:#x} was empty. No shader access, initialization or alias transfer",
            p.observed);
        Ok(())
    }
}

// Only prepare a copy for ordinary, directly identified table images. The
// later placement walk still checks every original operand and exact view.
// No shader instruction, payload, grid shape or register predicts emptiness.
pub(super) fn ordinary_image_bindings(group: &[Check]) -> bool {
    if !Pins::tracks_images(group, true, true) {
        return false;
    }
    let (mut read, mut write, mut list) = (false, false, false);
    for c in group {
        let a = &c.access;
        if a.raster_ordered || a.inactive.is_some() {
            return false;
        }
        match (a.class, a.kind, a.read, a.write) {
            (Class::Srv, Kind::Texture2d { component: 9 | 14 }, true, false) => read = true,
            (Class::Uav, Kind::Texture2d { component: 9 | 14 }, false, true) => write = true,
            (Class::Srv, Kind::Structured { stride: 4 }, true, false) if !list => list = true,
            (Class::Cbv, Kind::ConstantBuffer { .. }, true, false)
            | (Class::Sampler, Kind::Sampler, true, false) => (),
            _ => return false,
        }
    }
    read && write
}

type Kernel = &'static MtlComputePso;
type Setup = (Kernel, u64, u64, Option<(Kernel, u64, u64)>);

impl Plan {
    pub(in crate::metal) fn arm_empty(
        &mut self,
        source: u64,
        proof: Option<&Arc<TiledStores>>,
    ) -> Result<Option<Setup>, String> {
        if !self.has_indirect_image_reader || !self.rays.is_empty() || !registry::strict_native() {
            return Ok(None);
        }
        let start = self.color_start;
        let (g, checks, _) = self.current_dispatch()?;
        if g.kind != GroupKind::IndirectCompute
            || g.tiles.is_some()
            || g.empty.is_some()
            || !ordinary_image_bindings(checks)
        {
            return Ok(None);
        }
        // A sealed library may provide only the original copy. The
        // absence of an optional entry never relaxes an admission check.
        let pair = match proof {
            Some(p)
                if p.uses_gather()
                    && checks
                        .iter()
                        .map(|c| (c.row, &c.access))
                        .eq(p.bindings().iter().enumerate()) =>
            {
                clear::pair_kernel()?.map(|kernel| (p, kernel))
            }
            _ => None,
        };
        let (args, setup) = if let Some((p, kernel)) = pair {
            let [_, discard] = clear::handoff_kernels()?.ok_or("missing pair discard kernel")?;
            let args = Arguments::pair(start, source, p.clone())?;
            let [params, launch, grid, target] = args.pair_addresses();
            (
                args,
                (kernel, params, launch, Some((&**discard, grid, target))),
            )
        } else {
            let Some(kernel) = indirect::utility::optional_expand()? else {
                return Ok(None);
            };
            let args = Arguments {
                start,
                source,
                proof: None,
                buffer: Shared::new(size_of::<Grids>())?,
            };
            let setup = (
                kernel,
                args.address(0),
                args.address(offset_of!(Grids, launch)),
                None,
            );
            (args, setup)
        };
        g.empty = Some(Arc::new(args));
        self.checks_indirect_images = true;
        Ok(Some(setup))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_all_three_legal_words_and_at_least_one_zero() {
        for g in [[0, 1, 1], [65535, 0, 2], [1, 2, 0], [0; 3]] {
            assert!(no_groups(g));
        }
        for g in [[1; 3], [65535; 3], [0, 65536, 1], [u32::MAX, 0, 0]] {
            assert!(!no_groups(g));
        }
    }
}
