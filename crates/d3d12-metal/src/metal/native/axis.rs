//! Direct dispatch can exclude a fixed image when no launched thread can
//! consume its handle. Keep the exact physical write, allocation, alias and
//! residency checks. Isolate only incompatible slots in private tables.
use super::{
    aliases::{Aliases, Mode},
    record::Check,
    registry::{Generation, Pins, Registry},
    views::View,
    GroupKind, Plan,
};
use crate::metal::pipeline::{ComputePipeline, MtlComputePipeline};
use dxil_metal::{
    native::NativeBindings,
    native_dxil::{Binding, DispatchUses, ResourceAccess, ResourceKind},
    runtime::DescriptorTableEntry as Slot,
    CompiledShader, DescriptorRangeType as Class, RootSignature, ShaderProducer, ShaderStage,
};
use objc2::rc::Retained;
use std::sync::Arc;

pub(in crate::metal) fn eligible(a: &ResourceAccess) -> bool {
    a.class == Class::Srv
        && matches!(a.kind, ResourceKind::Texture2d { .. })
        && matches!(a.binding, Binding::Table { .. })
        && a.count == Some(1)
        && a.index_value.is_none()
        && a.root_index.is_none()
        && !a.nonuniform
        && a.read
        && !a.write
        && !a.comparison
        && !a.atomic
        && !a.counter
        && !a.globally_coherent
        && !a.raster_ordered
}

pub(in crate::metal) fn checked(
    dxil: &[u8],
    rs: &RootSignature,
    shader: &CompiledShader,
) -> Result<Option<DispatchUses>, String> {
    let (ShaderProducer::NativeDxil, ShaderStage::Compute, Some(NativeBindings::Dxil(rows))) =
        (shader.producer, shader.stage, &shader.native_bindings)
    else {
        return Ok(None);
    };
    if !rows.iter().any(eligible)
        || rows
            .iter()
            .any(|a| a.guarded_index() || a.inactive.is_some() || a.mip_guard.is_some())
    {
        return Ok(None);
    }
    let Some(proof) = DispatchUses::from_dxil(dxil, rs).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    proof
        .for_library(rows)
        .map(Some)
        .ok_or_else(|| "dispatch axis proof disagrees with the complete native binding plan".into())
}

// The public fields of a pipeline can be replaced. Pin the exact original
// objects and never transfer this proof to another shader, PSO or root.
pub(in crate::metal) struct Pipeline {
    pub(in crate::metal) proof: Option<DispatchUses>,
    pub(in crate::metal) stores: Option<Arc<dxil_metal::native_dxil::ImageStores>>,
    pub(in crate::metal) tiles: Option<Arc<dxil_metal::native_dxil::TiledStores>>,
    pub(in crate::metal) heap_directory: bool,
    shader: Arc<CompiledShader>,
    pso: Retained<MtlComputePipeline>,
    root: u128,
}
impl Pipeline {
    /// True when the compute pipeline has axis proofs, stores, tiles, or a direct
    /// heap directory that lock it to its unspecialized PSO and threadgroup size.
    /// Does not require a compiled Metal PSO (safe during archive coverage checks).
    pub(in crate::metal) fn is_locked(
        dxil: &[u8],
        rs: &RootSignature,
        shader: &CompiledShader,
    ) -> Result<bool, String> {
        if checked(dxil, rs, shader)?.is_some()
            || super::handoff::checked(dxil, rs, shader)?.is_some()
            || super::tiles::checked(dxil, rs, shader)?.is_some()
        {
            return Ok(true);
        }
        if let Some(rows) = heap_rows(shader) {
            use dxil_metal::native_dxil::indexed;
            if shader.producer != ShaderProducer::NativeDxil
                || shader.stage != ShaderStage::Compute
                || !indexed::matches_optimized_access(dxil, rs, rows).map_err(|e| e.to_string())?
            {
                return Err("direct heap directory disagrees with the compute recipe".into());
            }
            return Ok(true);
        }
        Ok(false)
    }

    pub(in crate::metal) fn new(
        dxil: &[u8],
        rs: &RootSignature,
        shader: &Arc<CompiledShader>,
        pso: &Retained<MtlComputePipeline>,
    ) -> Result<Option<Box<Self>>, String> {
        let proof = checked(dxil, rs, shader)?;
        let stores = super::handoff::checked(dxil, rs, shader)?;
        let tiles = super::tiles::checked(dxil, rs, shader)?;
        // The direct heap entry has no ordinary argument layout. Recheck
        // the exact consumers from the recipe even on a cache hit. This
        // parses DXIL without building a new library or reading live data.
        let heap_directory = if let Some(rows) = heap_rows(shader) {
            use dxil_metal::native_dxil::indexed;
            if shader.producer != ShaderProducer::NativeDxil
                || shader.stage != ShaderStage::Compute
                || !indexed::matches_optimized_access(dxil, rs, rows).map_err(|e| e.to_string())?
            {
                return Err("direct heap directory disagrees with the compute recipe".into());
            }
            true
        } else {
            false
        };
        // A possible earlier reader needs no coordinate proof. Keep its
        // original PSO, root and shader together for the late alias check.
        let reader = matches!(&shader.native_bindings, Some(NativeBindings::Dxil(rows))
            if shader.producer == ShaderProducer::NativeDxil
                && rows.iter().any(eligible)
                && rows.iter().any(|a| a.class == Class::Uav && a.write)
                && super::registry::strict_native());
        let keep =
            proof.is_some() || stores.is_some() || tiles.is_some() || reader || heap_directory;
        Ok(keep.then(|| {
            Box::new(Self {
                proof,
                stores,
                tiles,
                heap_directory,
                shader: shader.clone(),
                pso: pso.clone(),
                root: rs.hash(),
            })
        }))
    }

    fn identifies(&self, p: &ComputePipeline) -> bool {
        Arc::ptr_eq(&self.shader, &p.shader)
            && std::ptr::eq(&*self.pso, &*p.pso)
            && self.root == p.rs.hash()
            && p.tbuf_spec.is_none()
    }

    pub(in crate::metal) fn plain_image_dispatch(&self, p: &ComputePipeline) -> bool {
        self.identifies(p)
            && matches!(p.shader.reflection.info, dxil_metal::StageInfo::Compute { threadgroup_size }
                if threadgroup_size == p.threadgroup)
    }

    pub(in crate::metal) fn check(&self, p: &ComputePipeline) -> Result<(), String> {
        // Retaining a potential reader alone changes no ordinary admission.
        if (self.proof.is_some() || self.stores.is_some() || self.tiles.is_some())
            && !self.identifies(p)
        {
            return Err("dispatch axis proof no longer identifies this compute pipeline".into());
        }
        Ok(())
    }
}

pub(in crate::metal) fn has_heap_rows(shader: &CompiledShader) -> bool {
    heap_rows(shader).is_some()
}

fn heap_rows(shader: &CompiledShader) -> Option<&[ResourceAccess]> {
    match &shader.native_bindings {
        Some(NativeBindings::Dxil(rows)) if rows.iter().any(ResourceAccess::guarded_heap) => {
            Some(rows)
        }
        _ => None,
    }
}

// Check both directions when binding the Metal PSO. Neither adding a
// directory to an old shader nor stripping one from a new shader is safe.
pub(in crate::metal) fn check_heap_pipeline(p: &ComputePipeline) -> Result<(), String> {
    if let Some(saved) = p.axis.as_ref().filter(|s| s.heap_directory) {
        if saved.plain_image_dispatch(p) && p.linear_trial().is_none() {
            return Ok(());
        }
    } else if heap_rows(&p.shader).is_none() {
        return Ok(());
    }
    Err("direct heap directory no longer identifies this compute pipeline".into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Use {
    Ordinary,
    Required,
    Unused,
}

impl Plan {
    pub(in crate::metal) fn dispatch_uses(
        &mut self,
        proof: &DispatchUses,
        threads: [u32; 3],
        groups: Option<[u32; 3]>,
    ) -> Result<(), String> {
        let (group, checks, _) = self.current_dispatch()?;
        if !matches!(
            (group.kind, groups),
            (GroupKind::Compute, Some(_)) | (GroupKind::IndirectCompute, None)
        ) {
            return Err("invalid dispatch shape for axis proof".into());
        }
        for c in checks.iter_mut() {
            if c.producer != ShaderProducer::NativeDxil || c.stage != ShaderStage::Compute {
                return Err("dispatch axis proof needs a single native DXIL stage".into());
            }
            if eligible(&c.access) {
                c.axis = Use::Required;
            }
        }
        // A single compute stage records checks in original row order.
        // Inline constants can leave gaps. Walk both lists once per call.
        if let Some(groups) = groups {
            let mut recorded = checks.iter_mut().peekable();
            for (row, access) in proof.unused(threads, groups) {
                while recorded.next_if(|c| c.row < row).is_some() {}
                if let Some(c) = recorded.next_if(|c| c.row == row) {
                    if c.axis == Use::Required && c.access == *access {
                        c.axis = Use::Unused;
                    }
                }
            }
        }
        Ok(())
    }
}

impl Check {
    pub(super) fn exclude(
        &self,
        slot: Slot,
        address: Option<usize>,
        exact: Option<Generation>,
        live: &Registry,
        keep: &mut Pins,
        aliases: &mut Aliases,
    ) -> Result<(), String> {
        if slot != Slot::NULL {
            let generation =
                exact.ok_or("unused image needs the exact original typed buffer write")?;
            let (resource, view, _) = live.view(Class::Srv, slot, Some(generation), keep)?;
            let View::Typed { bytes, .. } = *view else {
                return Err("unused image requires a tracked typed buffer SRV".into());
            };
            live.view_buffer(resource, exact, slot.gpu_va, bytes, Class::Srv)?;
            aliases.buffer(slot.gpu_va, slot.gpu_va + bytes, Mode::Read);
        }
        aliases
            .tables
            .as_mut()
            .ok_or("unused image needs a private dispatch table")?
            .exclude(self.access.binding, address.filter(|_| slot == Slot::NULL))
    }
}
