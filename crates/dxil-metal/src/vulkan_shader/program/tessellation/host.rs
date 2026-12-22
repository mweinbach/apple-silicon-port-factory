//! Bind a paired interface to concrete Metal allocations before encoding.
//! The host retains pipeline, render pass and synchronization ownership.
use super::super::metal4;
use super::*;
use objc2::{rc::Retained, runtime::ProtocolObject as Obj};
use objc2_foundation::NSCopying;
use objc2_metal::*;
use std::ptr::NonNull;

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

/// Argument tables and the allocations they reference, for one patch list.
pub struct BoundDraw<'a> {
    plan: Draw,
    control: Retained<Obj<dyn MTL4ArgumentTable>>,
    evaluation: Retained<Obj<dyn MTL4ArgumentTable>>,
    state: Retained<Buffer>,
    buffers: Vec<&'a Buffer>,
    textures: Vec<&'a Texture>,
    /// Tables hold only the resource IDs of these samplers.
    _samplers: Vec<Retained<Obj<dyn MTLSamplerState>>>,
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
        // draw() requires a complete, compatible pair.
        let (control, evaluation) = (
            self.control.as_ref().unwrap(),
            self.evaluation.as_ref().unwrap(),
        );
        // SAFETY: Metal copies exactly this live array.
        let state = unsafe {
            device.newBufferWithBytes_length_options(
                NonNull::from(&plan.state).cast(),
                std::mem::size_of_val(&plan.state),
                MTLResourceOptions::StorageModeShared,
            )
        }
        .ok_or_else(|| unsupported("cannot create patch state"))?;
        let mut bound = BoundDraw {
            plan,
            control: metal4::table(device, 31, 128, 16)?,
            evaluation: metal4::table(device, 31, 128, 16)?,
            state,
            buffers: vec![vertices, patches, factors],
            textures: vec![],
            _samplers: vec![],
        };
        for (table, slots) in [
            (
                &bound.control,
                &[(VERTICES, vertices), (PATCHES, patches), (FACTORS, factors)][..],
            ),
            (&bound.evaluation, &[(PATCHES, patches), (FACTORS, factors)][..]),
        ] {
            // SAFETY: fixed slots inside a full-size table. The caller keeps the
            // checked allocations alive through the borrow.
            unsafe {
                table.setAddress_atIndex(bound.state.gpuAddress(), STATE);
                for (slot, b) in slots {
                    table.setAddress_atIndex(b.gpuAddress(), *slot);
                }
            }
        }
        for (model, layout) in [
            (Model::TessellationControl, control),
            (Model::TessellationEvaluation, evaluation),
        ] {
            let table = if model == Model::TessellationControl {
                &bound.control
            } else {
                &bound.evaluation
            };
            for r in &layout.resources {
                let slot = r.slot as usize;
                // SAFETY: check() limits every slot to these full-size tables.
                match (r.kind, resolve(model, r)) {
                    (
                        ResourceKind::Uniform | ResourceKind::Storage | ResourceKind::Push,
                        Some(Argument::Buffer(b)),
                    ) if b.device().registryID() == id
                        && b.length() >= r.bytes as usize
                        && readable(b) =>
                    {
                        unsafe { table.setAddress_atIndex(b.gpuAddress(), slot) };
                        bound.buffers.push(b);
                    }
                    (ResourceKind::Texture2d, Some(Argument::Texture(t)))
                        if t.device().registryID() == id
                            && sampled(device, t)
                            && t.buffer().is_none_or(|b| readable(&b)) =>
                    {
                        unsafe { table.setTexture_atIndex(t.gpuResourceID(), slot) };
                        bound.textures.push(t);
                    }
                    (ResourceKind::StorageImage2d, Some(Argument::Texture(t)))
                        if t.device().registryID() == id
                            && t.textureType() == MTLTextureType::Type2D
                            && t.sampleCount() == 1
                            && (!r.writable || t.usage().contains(MTLTextureUsage::ShaderWrite))
                            && t.buffer().is_none_or(|b| readable(&b)) =>
                    {
                        unsafe { table.setTexture_atIndex(t.gpuResourceID(), slot) };
                        bound.textures.push(t);
                    }
                    (ResourceKind::Sampler, Some(Argument::Sampler(s)))
                        if s.normalizedCoordinates() =>
                    {
                        let desc = s.copy();
                        desc.setSupportArgumentBuffers(true);
                        let s = device
                            .newSamplerStateWithDescriptor(&desc)
                            .ok_or_else(|| unsupported("cannot create patch sampler"))?;
                        unsafe { table.setSamplerState_atIndex(s.gpuResourceID(), slot) };
                        bound._samplers.push(s);
                    }
                    _ => {
                        return Err(invalid(format!(
                            "missing or incompatible {model:?} binding {r:?}"
                        )))
                    }
                }
            }
        }
        Ok(bound)
    }
}

impl BoundDraw<'_> {
    /// Metal 4 has no implicit residency. Add every allocation the draw uses.
    pub fn add_residency(&self, set: &Obj<dyn MTLResidencySet>) {
        set.addAllocation(Obj::from_ref(&*self.state));
        for b in &self.buffers {
            set.addAllocation(Obj::from_ref(*b));
        }
        for t in &self.textures {
            set.addAllocation(Obj::from_ref(*t));
        }
    }

    /// Encode the control dispatch on an active encoder.
    ///
    /// # Safety
    /// Select this interface's linked control pipeline on the same device.
    /// Supply assembled vertices and resources matching the source, including
    /// all dynamic index bounds. Ensure storage remains live, resident, free
    /// of hidden aliases and synchronized for GPU access through completion.
    pub unsafe fn dispatch(&self, enc: &Obj<dyn MTL4ComputeCommandEncoder>) {
        enc.setArgumentTable(Some(&self.control));
        enc.dispatchThreadgroups_threadsPerThreadgroup(
            line(self.plan.patch_count),
            line(self.plan.threads_per_patch),
        );
    }

    /// Draw the patch list on an active render encoder.
    ///
    /// # Safety
    /// The dispatch safety requirements apply here as well. Make its writes
    /// visible to the object and mesh stages first. Select a pipeline configured
    /// by `configure_mesh` and bind compatible fragment resources and draw state.
    pub unsafe fn draw(&self, enc: &Obj<dyn MTL4RenderCommandEncoder>) {
        enc.setArgumentTable_atStages(
            &self.evaluation,
            MTLRenderStages::Object | MTLRenderStages::Mesh,
        );
        enc.drawMeshThreadgroups_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(
            line(self.plan.patch_count),
            line(1),
            line(self.plan.mesh_threads),
        );
    }
}

fn line(n: u32) -> MTLSize {
    MTLSize {
        width: n as usize,
        height: 1,
        depth: 1,
    }
}
