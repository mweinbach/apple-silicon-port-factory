//! One recorded, unexpanded ExecuteIndirect dispatch. Admission owns the
//! arguments exclusively until rejection or GPU completion. The predicate
//! for a compatibility discard is evaluated at the dispatch, on the GPU.
use super::{
    guarded::{Report, Shared},
    handoff::Discard,
    registry::{self, Pins},
    GroupKind, Input, Plan,
};
use dxil_metal::{
    native::NativeBindings,
    native_dxil::{ResourceKind, TiledStores},
    CompiledShader, RootSignature, ShaderProducer, ShaderStage, StageInfo,
};
use objc2_metal::MTLBuffer;
use std::{
    mem::offset_of,
    sync::{Arc, OnceLock},
};

pub(super) mod pair;

pub(super) fn checked(
    dxil: &[u8],
    root: &RootSignature,
    shader: &CompiledShader,
) -> Result<Option<Arc<TiledStores>>, String> {
    let (
        ShaderProducer::NativeDxil,
        ShaderStage::Compute,
        Some(NativeBindings::Dxil(rows)),
        StageInfo::Compute { threadgroup_size },
    ) = (
        shader.producer,
        shader.stage,
        &shader.native_bindings,
        &shader.reflection.info,
    )
    else {
        return Ok(None);
    };
    // Negative fast path only. Avoid decoding unrelated pipelines again.
    if *threadgroup_size != TiledStores::THREADS
        || !rows
            .iter()
            .any(|a| a.kind == ResourceKind::Structured { stride: 4 })
        || !matches!(rows.iter().filter(|a| a.write && !a.read).count(), 1 | 2)
        || !registry::strict_native()
    {
        return Ok(None);
    }
    let Some(proof) = TiledStores::including_gathers(dxil, root).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let proof = proof
        .for_library(rows)
        .ok_or("tiled stores disagree with the complete native binding plan")?;
    Ok(Some(Arc::new(proof)))
}

// PFImageTiles followed by a read-only PFImageDiscard. The two indirect
// grids are independent of the discard's texture argument. Only the GPU
// can open either grid on an exceptional transfer.
#[repr(C)]
#[derive(Default, Copy, Clone, PartialEq, Eq)]
struct Tiles {
    counts: [u32; 3],
    status: u32,
    discard: [u32; 3],
    index: u32,
    observed: [u32; 3],
    tile: u32,
    width: u32,
    height: u32,
    capacity: u32,
    enabled: u32,
    args: u64,
    tiles: u64,
    target: Discard,
}
const _: () = assert!(
    size_of::<Tiles>() == 112
        && offset_of!(Tiles, discard) == 16
        && offset_of!(Tiles, observed) == 32
        && offset_of!(Tiles, args) == 64
        && offset_of!(Tiles, target) == 80
);

pub(in crate::metal) struct Arguments {
    pub(super) proof: Arc<TiledStores>,
    pub(super) start: usize,
    args: u64,
    buffer: Shared,
}

impl Arguments {
    pub(in crate::metal) fn addresses(&self) -> [u64; 3] {
        let p = self.buffer.0.gpuAddress();
        [
            p,
            p + offset_of!(Tiles, discard) as u64,
            p + offset_of!(Tiles, target) as u64,
        ]
    }

    fn write(&self, mut record: Tiles) {
        record.args = self.args;
        unsafe {
            self.buffer
                .0
                .contents()
                .cast::<Tiles>()
                .as_ptr()
                .write(record)
        };
    }

    pub(super) fn ordinary(
        self: &Arc<Self>,
        inputs: &[Input],
        keep: &mut Pins,
    ) -> Result<(), String> {
        if !matches!(inputs, [Input::Buffer(_, address, 12)] if address.va() == self.args) {
            return Err("tiled dispatch lost its sole recorded argument".into());
        }
        // Clear any attempted transfer on a rejected submission. Even the
        // pass-through kernel needs the private allocation kept resident.
        self.write(Tiles::default());
        keep.tile_arguments.push(self.clone());
        Ok(())
    }

    pub(super) fn guard(
        self: &Arc<Self>,
        keep: &mut Pins,
        owner: usize,
        list: u64,
        capacity: u32,
        target: u64,
        [width, height, _]: [u32; 3],
        warning: String,
    ) -> Result<(), String> {
        if list == 0 || list % 4 != 0 || capacity == 0 || target == 0 || width == 0 || height == 0 {
            return Err("invalid tiled transfer arguments".into());
        }
        self.write(Tiles {
            enabled: 1,
            tiles: list,
            capacity,
            width,
            height,
            target: Discard::new(target, width, height),
            ..Default::default()
        });
        let invalidation = Arc::new(OnceLock::new());
        keep.tile_warnings.push((owner, invalidation.clone()));
        keep.reports.push(Box::new(Witness {
            args: self.clone(),
            invalidation,
            warning,
        }));
        Ok(())
    }
}

// A protected sibling transfer publishes its warning after the queue
// joins this positive GPU report with every physical completion.
pub(super) struct Notice {
    pub(super) history: String,
    pub(super) after_success: Option<Arc<OnceLock<String>>>,
}

struct Witness {
    args: Arc<Arguments>,
    invalidation: Arc<OnceLock<Notice>>,
    warning: String,
}
impl Report for Witness {
    fn check(&self) -> Result<(), String> {
        let p = unsafe {
            self.args
                .buffer
                .0
                .contents()
                .cast::<Tiles>()
                .as_ptr()
                .read()
        };
        let [x, y, z] = p.observed;
        if p.status != 1
            || p.enabled != 1
            || !(1..=65535).contains(&x)
            || [y, z] != [1, 1]
            || x > p.capacity
            || p.index >= x
            || (p.tile & 65535) * 8 >= p.width
            || (p.tile >> 16) * 8 >= p.height
            || p.counts != p.observed
            || p.discard != [p.width.div_ceil(8), p.height.div_ceil(8), 1]
        {
            return Err(format!(
                "placed image handoff failed the GPU tile check (status {}, grid {:?}, list length {}, witness {} word {:#x}, image {}x{}, discard {:?}, dispatch {:?})",
                p.status, p.observed, p.capacity, p.index, p.tile, p.width, p.height, p.discard, p.counts));
        }
        // A rejected admission or a suppressed transfer never earns a
        // compatibility warning. Publish before the queue's guest signals.
        let Notice {
            history,
            after_success,
        } = self
            .invalidation
            .get()
            .ok_or("missing tiled image invalidation")?;
        let message = format!(
            "{}. GPU grid {:?}, list[{}] = {:#x}. {history}",
            self.warning, p.observed, p.index, p.tile
        );
        if let Some(notice) = after_success {
            notice
                .set(message)
                .map_err(|_| "duplicate tiled image report")?;
        } else {
            log::warn!(target: "d3d", "{message}");
        }
        Ok(())
    }
}

impl Plan {
    pub(in crate::metal) fn arm_tiles(
        &mut self,
        proof: &Arc<TiledStores>,
        args: u64,
    ) -> Result<Arc<Arguments>, String> {
        let start = self.color_start;
        let (g, checks, _) = self.current_dispatch()?;
        if g.kind != GroupKind::IndirectCompute
            || proof.uses_gather()
            || g.tiles.is_some()
            || checks.len() != proof.bindings().len()
            || checks
                .iter()
                .enumerate()
                .any(|(n, c)| c.row != n || c.access != proof.bindings()[n])
        {
            return Err("tiled store proof no longer describes this recorded dispatch".into());
        }
        let private = Arc::new(Arguments {
            proof: proof.clone(),
            start,
            args,
            buffer: Shared::new(size_of::<Tiles>())?,
        });
        g.tiles = Some(private.clone());
        self.checks_indirect_images = true;
        Ok(private)
    }

    // Only a fully encoded plain command may establish the possible reader.
    pub(in crate::metal) fn finish_plain_indirect(&mut self) {
        let need_reader = !self.has_indirect_image_reader;
        let Ok((g, checks, _)) = self.current_dispatch() else {
            return;
        };
        if g.kind != GroupKind::IndirectCompute {
            return;
        }
        g.plain_indirect = true;
        // Volatile slots are unknown until submission, but the earlier
        // operation must at least be capable of reading a whole image.
        // Avoid extra encoders and grid storage until that is possible.
        let reader = need_reader
            && g.projection.is_none()
            && g.inactive.is_none()
            && g.indexed.is_none()
            && g.line_heap.is_none()
            && checks.iter().any(|c| c.possible_indirect_reader())
            && Pins::tracks_images(checks, false, true);
        self.has_indirect_image_reader |= reader;
        self.has_plain_indirect = true;
    }
}
