//! Bind a paired interface to concrete Metal allocations before encoding.
//! The host retains pipeline, render pass and synchronization ownership.
use super::*;
use objc2::{rc::Retained, runtime::ProtocolObject as Obj};
use objc2_metal::*;
use std::{mem::size_of_val, ptr::NonNull};

type Buffer = Obj<dyn MTLBuffer>;
type Texture = Obj<dyn MTLTexture>;

/// All bindings begin at byte zero. Use separate writable allocations.
#[derive(Clone, Copy)]
pub struct PatchBuffers<'a> {
    pub vertices: &'a Buffer,
    pub patches: &'a Buffer,
    pub factors: &'a Buffer,
}

/// Supply original Vulkan uniform/push bytes or the equivalent Metal view
/// and sampler. A descriptor is necessary to check normalized coordinates.
#[derive(Clone, Copy)]
pub enum Argument<'a> {
    Buffer(&'a Buffer),
    Texture(&'a Texture),
    Sampler(&'a MTLSamplerDescriptor),
}

enum Bound<'a> {
    Buffer(usize, &'a Buffer),
    Texture(usize, &'a Texture),
    Sampler(usize, Retained<Obj<dyn MTLSamplerState>>),
}

pub struct BoundDraw<'a> {
    plan: Draw,
    buffers: PatchBuffers<'a>,
    control: Vec<Bound<'a>>,
    evaluation: Vec<Bound<'a>>,
}

// Check actual address spans, including directly overlapping buffer views.
// The caller must also exclude aliasing via separate heap/texture mappings.
fn overlap(a: &Buffer, b: &Buffer) -> bool {
    let (a, b) = if a.gpuAddress() <= b.gpuAddress() {
        (a, b)
    } else {
        (b, a)
    };
    b.gpuAddress() - a.gpuAddress() < a.length() as u64
}

fn sampled(device: &Obj<dyn MTLDevice>, t: &Texture) -> bool {
    use MTLPixelFormat as F;
    if t.textureType() != MTLTextureType::Type2D
        || t.sampleCount() != 1
        || !(t.usage().is_empty() || t.usage().contains(MTLTextureUsage::ShaderRead))
    {
        return false;
    }
    // Accept formats with a float sampling path and both nearest and
    // linear filtering. Other view formats need a separate format check.
    match t.pixelFormat() {
        F::R8Unorm
        | F::RG8Unorm
        | F::RGBA8Unorm
        | F::RGBA8Unorm_sRGB
        | F::BGRA8Unorm
        | F::BGRA8Unorm_sRGB
        | F::R16Unorm
        | F::RG16Unorm
        | F::RGBA16Unorm
        | F::R16Float
        | F::RG16Float
        | F::RGBA16Float => true,
        F::R32Float | F::RG32Float | F::RGBA32Float => device.supports32BitFloatFiltering(),
        _ => false,
    }
}

impl Interface {
    /// Resolve each final slot by its stage and original descriptor or push
    /// range. The callback must reproduce the source state, including shared
    /// Vulkan descriptors, address/filter/LOD settings and texture contents.
    pub fn bind<'a>(
        &self,
        device: &Obj<dyn MTLDevice>,
        patch_count: u32,
        input_points: u32,
        buffers: PatchBuffers<'a>,
        mut resolve: impl FnMut(Model, &Resource) -> Option<Argument<'a>>,
    ) -> Result<BoundDraw<'a>> {
        let plan = self.draw(patch_count, input_points)?;
        super::metal::check_device(device)?;
        let id = device.registryID();
        let PatchBuffers {
            vertices,
            patches,
            factors,
        } = buffers;
        let readable = |b: &Buffer| !overlap(b, patches) && !overlap(b, factors);
        for (b, n) in [
            (vertices, plan.vertex_bytes),
            (patches, plan.patch_bytes),
            (factors, plan.factor_bytes),
        ] {
            if b.device().registryID() != id || b.length() < n {
                return Err(invalid(format!(
                    "wrong device or short tessellation buffer, need {n} bytes"
                )));
            }
        }
        if !readable(vertices) || overlap(patches, factors) {
            return Err(invalid("overlapping writable patch buffers"));
        }
        let mut bind = |model, layout: &StageLayout| {
            layout
                .resources
                .iter()
                .map(|r| {
                    let slot = r.slot as usize;
                    match (r.kind, resolve(model, r)) {
                        (
                            ResourceKind::Uniform | ResourceKind::Storage | ResourceKind::Push,
                            Some(Argument::Buffer(b)),
                        )
                            if b.device().registryID() == id
                                && b.length() >= r.bytes as usize
                                && readable(b) =>
                        {
                            Ok(Bound::Buffer(slot, b))
                        }
                        (ResourceKind::Texture2d, Some(Argument::Texture(t)))
                            if t.device().registryID() == id
                                && sampled(device, t)
                                && t.buffer().is_none_or(|b| readable(&b)) =>
                        {
                            Ok(Bound::Texture(slot, t))
                        }
                        (ResourceKind::StorageImage2d, Some(Argument::Texture(t)))
                            if t.device().registryID() == id
                                && t.textureType() == MTLTextureType::Type2D
                                && t.sampleCount() == 1
                                && (!r.writable || t.usage().contains(MTLTextureUsage::ShaderWrite))
                                && t.buffer().is_none_or(|b| readable(&b)) =>
                        {
                            Ok(Bound::Texture(slot, t))
                        }
                        (ResourceKind::Sampler, Some(Argument::Sampler(s)))
                            if s.normalizedCoordinates() =>
                        {
                            device
                                .newSamplerStateWithDescriptor(s)
                                .map(|s| Bound::Sampler(slot, s))
                                .ok_or_else(|| unsupported("cannot create patch sampler"))
                        }
                        _ => Err(invalid(format!(
                            "missing or incompatible {model:?} binding {r:?}"
                        ))),
                    }
                })
                .collect::<Result<Vec<_>>>()
        };
        // draw() requires a complete, compatible pair.
        Ok(BoundDraw {
            plan,
            buffers,
            control: bind(Model::TessellationControl, self.control.as_ref().unwrap())?,
            evaluation: bind(
                Model::TessellationEvaluation,
                self.evaluation.as_ref().unwrap(),
            )?,
        })
    }
}

impl BoundDraw<'_> {
    /// Encode the control dispatch on an active encoder.
    ///
    /// # Safety
    /// Select this interface's linked control pipeline on the same device.
    /// Supply assembled vertices and resources matching the source, including
    /// all dynamic index bounds. Ensure storage remains live, resident, free
    /// of hidden aliases and synchronized for GPU access through completion.
    pub unsafe fn dispatch(&self, enc: &Obj<dyn MTLComputeCommandEncoder>) {
        let d = &self.plan;
        let size = |n: u32| MTLSize {
            width: n as usize,
            height: 1,
            depth: 1,
        };
        unsafe {
            enc.setBytes_length_atIndex(
                NonNull::from(&d.state).cast(),
                size_of_val(&d.state),
                STATE,
            );
            for (i, b) in [
                (VERTICES, self.buffers.vertices),
                (PATCHES, self.buffers.patches),
                (FACTORS, self.buffers.factors),
            ] {
                enc.setBuffer_offset_atIndex(Some(b), 0, i);
            }
            for r in &self.control {
                match r {
                    Bound::Buffer(i, b) => enc.setBuffer_offset_atIndex(Some(b), 0, *i),
                    Bound::Texture(i, t) => enc.setTexture_atIndex(Some(t), *i),
                    Bound::Sampler(i, s) => enc.setSamplerState_atIndex(Some(s), *i),
                }
            }
        }
        enc.dispatchThreadgroups_threadsPerThreadgroup(
            size(d.patch_count),
            size(d.threads_per_patch),
        );
    }

    /// Submit the non-indexed patch list on an active render encoder.
    ///
    /// # Safety
    /// The dispatch safety requirements apply here as well. Make its writes
    /// visible first. Select the matching evaluation pipeline configured by
    /// `configure_render` and bind compatible fragment resources and draw state.
    pub unsafe fn draw(&self, enc: &Obj<dyn MTLRenderCommandEncoder>) {
        let d = &self.plan;
        unsafe {
            enc.setVertexBytes_length_atIndex(
                NonNull::from(&d.state).cast(),
                size_of_val(&d.state),
                STATE,
            );
            enc.setVertexBuffer_offset_atIndex(Some(self.buffers.patches), 0, PATCHES);
            for r in &self.evaluation {
                match r {
                    Bound::Buffer(i, b) => enc.setVertexBuffer_offset_atIndex(Some(b), 0, *i),
                    Bound::Texture(i, t) => enc.setVertexTexture_atIndex(Some(t), *i),
                    Bound::Sampler(i, s) => enc.setVertexSamplerState_atIndex(Some(s), *i),
                }
            }
            enc.setTessellationFactorBuffer_offset_instanceStride(Some(self.buffers.factors), 0, 0);
            enc.drawPatches_patchStart_patchCount_patchIndexBuffer_patchIndexBufferOffset_instanceCount_baseInstance(
                d.state[1] as usize,0,d.patch_count as usize,None,0,1,0);
        }
    }
}
