//! Pack checked final Metal views. Metal cannot recover the original Vulkan
//! creation state from a TLAS or sampler. The submitting host supplies those
//! equivalences and all indirect residency as specified in the wire contract.
use super::*;
use objc2::{rc::Retained, runtime::ProtocolObject as Obj};
use objc2_metal::*;

#[derive(Clone, Copy)]
pub struct BufferView<'a> {
    pub buffer: &'a Obj<dyn MTLBuffer>,
    pub offset: usize,
    pub bytes: usize,
}
impl<'a> BufferView<'a> {
    pub fn whole(buffer: &'a Obj<dyn MTLBuffer>) -> Self {
        Self {
            buffer,
            offset: 0,
            bytes: buffer.length(),
        }
    }
    fn span(
        self,
        d: &Obj<dyn MTLDevice>,
        rs: &Obj<dyn MTLResidencySet>,
        min: u64,
    ) -> Result<[u64; 2]> {
        ensure(
            self.buffer.device().registryID() == d.registryID()
                && self.offset.is_multiple_of(4)
                && self.bytes > 0
                && self.bytes as u64 >= min
                && self
                    .offset
                    .checked_add(self.bytes)
                    .is_some_and(|n| n <= self.buffer.length()),
            "buffer device, alignment or extent",
        )?;
        let address = self
            .buffer
            .gpuAddress()
            .checked_add(self.offset as u64)
            .ok_or_else(|| invalid("buffer address overflow"))?;
        ensure(
            address != 0
                && address.is_multiple_of(4)
                && address.checked_add(self.bytes as u64).is_some(),
            "invalid buffer GPU address",
        )?;
        rs.addAllocation(Obj::from_ref(self.buffer));
        Ok([address, self.bytes as u64])
    }
}

pub enum Resource<'a> {
    Buffer(BufferView<'a>),
    Scene {
        top: &'a Obj<dyn MTLAccelerationStructure>,
        /// One original 24-bit record offset per Metal instance in TLAS order.
        bases: &'a [u32],
        /// The caller knows the BLAS build descriptors and geometry transforms.
        has_boxes: bool,
        has_position_data: bool,
    },
    Images(Vec<&'a Obj<dyn MTLTexture>>),
    Samplers(Vec<&'a Obj<dyn MTLSamplerState>>),
}

pub struct Launch<'a> {
    pub grid: [u32; 3],
    /// Exact order of Interface::bindings, including separate halves of combined images.
    pub bindings: Vec<Resource<'a>>,
    pub physical: Vec<BufferView<'a>>,
    /// Empty if unused. Otherwise one optional span per fixed record.
    pub records: Vec<Option<BufferView<'a>>>,
    pub invocations: Option<BufferView<'a>>,
}

/// Single submission. Keep this and all supplied resources (including
/// samplers) alive until the GPU finishes. Add referenced BLAS allocations
/// to the same residency set, then commit it and use it on the command buffer.
pub struct Prepared {
    owned: Vec<Retained<Obj<dyn MTLBuffer>>>,
    volume: u32,
}
impl Prepared {
    /// GPU address for Metal buffer slot zero.
    pub fn address(&self) -> u64 {
        self.owned.last().unwrap().gpuAddress()
    }
    /// # Safety
    /// Call only after observing completion of the command using this block.
    /// No GPU or CPU writer may still be using the status allocation.
    pub unsafe fn check_status(&self) -> Result<()> {
        let [faults, finished] = unsafe {
            self.owned[0]
                .contents()
                .as_ptr()
                .cast::<[u32; 2]>()
                .read_unaligned()
        };
        if faults != 0 || finished != self.volume {
            return Err(Failure::Compiler(format!(
                "ray dispatch faults {faults:#x}, completed {finished}/{}",
                self.volume
            )));
        }
        Ok(())
    }
    fn upload(
        &mut self,
        d: &Obj<dyn MTLDevice>,
        rs: &Obj<dyn MTLResidencySet>,
        words: &[u64],
    ) -> Result<u64> {
        if words.is_empty() {
            return Ok(0);
        }
        let buffer = d
            .newBufferWithLength_options(
                std::mem::size_of_val(words),
                MTLResourceOptions::StorageModeShared,
            )
            .ok_or_else(|| Failure::Compiler("ray argument allocation".into()))?;
        // Fresh shared allocation, exact extent, not yet visible to GPU work.
        unsafe {
            std::ptr::copy_nonoverlapping(
                words.as_ptr(),
                buffer.contents().as_ptr().cast(),
                words.len(),
            );
        }
        let address = buffer.gpuAddress();
        rs.addAllocation(Obj::from_ref(&*buffer));
        self.owned.push(buffer);
        Ok(address)
    }
}

fn handle(id: MTLResourceID) -> Result<u64> {
    // Metal defines MTLResourceID as one opaque uint64_t.
    let bits = unsafe { std::mem::transmute::<MTLResourceID, u64>(id) };
    ensure(bits != 0, "null Metal resource ID")?;
    Ok(bits)
}

fn image(
    d: &Obj<dyn MTLDevice>,
    rs: &Obj<dyn MTLResidencySet>,
    view: &Obj<dyn MTLTexture>,
    binding: &Binding,
) -> Result<u64> {
    use MTLPixelFormat as F;
    let store = binding.kind == Kind::StorageImage;
    let usage = if store {
        MTLTextureUsage::ShaderWrite
    } else {
        MTLTextureUsage::ShaderRead
    };
    let format = view.pixelFormat();
    let matches = match binding.image_format {
        1 => format == F::RGBA32Float,
        2 => format == F::RGBA16Float,
        4 => format == F::RGBA8Unorm,
        0 => {
            matches!(
                format,
                F::RGBA32Float | F::RGBA16Float | F::RGBA8Unorm | F::BGRA8Unorm
            ) || (!store && matches!(format, F::RGBA8Unorm_sRGB | F::BGRA8Unorm_sRGB))
        }
        _ => false,
    };
    ensure(
        view.device().registryID() == d.registryID()
            && view.textureType() == MTLTextureType::Type2D
            && view.sampleCount() == 1
            && view.usage().contains(usage)
            && matches
            && (!store || view.mipmapLevelCount() == 1),
        "unsupported image view, usage or format",
    )?;
    rs.addAllocation(Obj::from_ref(view));
    handle(view.gpuResourceID())
}

/// Bind final views for the checked interface. The caller must preserve the
/// source scene, sampler state, view mappings, synchronization and alias rules.
/// Dispatch exactly launch.grid and require command success plus check_status.
pub fn prepare(
    device: &Obj<dyn MTLDevice>,
    rs: &Obj<dyn MTLResidencySet>,
    functions: &[Function],
    interface: &serde_json::Value,
    launch: Launch<'_>,
) -> Result<Prepared> {
    let plan = Interface::decode(interface, functions)?;
    let d = device;
    ensure(
        rs.device().registryID() == d.registryID(),
        "residency set belongs to another Metal device",
    )?;
    let volume = launch
        .grid
        .into_iter()
        .try_fold(1u32, |n, x| n.checked_mul(x))
        .filter(|n| *n != 0)
        .ok_or_else(|| invalid("grid volume"))?;
    ensure(
        launch.bindings.len() == plan.bindings.len(),
        "binding count",
    )?;
    ensure(
        plan.physical_reads || launch.physical.is_empty(),
        "unexpected physical ranges",
    )?;
    let mut prepared = Prepared {
        owned: vec![],
        volume,
    };
    let status = prepared.upload(d, rs, &[0])?;
    let mut spans = vec![];
    for view in &launch.physical {
        spans.extend(view.span(d, rs, 4)?);
    }
    let physical = prepared.upload(d, rs, &spans)?;
    spans.clear();
    if !launch.records.is_empty() || plan.record_min_bytes.iter().any(|&n| n != 0) {
        ensure(
            launch.records.len() == plan.record_min_bytes.len(),
            "record count",
        )?;
        for (view, &min) in launch.records.iter().zip(&plan.record_min_bytes) {
            spans.extend(match view {
                Some(v) => v.span(d, rs, min.into())?,
                None if min == 0 => [0, 0],
                _ => return Err(invalid("missing record data")),
            });
        }
    }
    let records = prepared.upload(d, rs, &spans)?;
    let (frames, count) = match (launch.invocations, plan.groups.is_some()) {
        (Some(v), false) => (
            v.span(d, rs, u64::from(volume) * u64::from(INVOCATION_WORDS) * 4)?[0],
            u64::from(volume),
        ),
        (None, true) => (0, 0),
        _ => return Err(invalid("invocation state does not match program kind")),
    };
    let [x, y, z] = launch.grid.map(u64::from);
    let mut words = vec![
        status,
        physical,
        launch.physical.len() as u64,
        records,
        launch.records.len() as u64,
        frames,
        count,
        x | (y << 32),
        z,
    ];
    let mut samplers = Set::new();
    for (b, input) in plan.bindings.iter().zip(launch.bindings) {
        ensure(words.len() == b.word as usize, "binding offset")?;
        match (b.kind, input) {
            (Kind::Uniform | Kind::Storage | Kind::Push, Resource::Buffer(v)) => {
                words.extend(v.span(d, rs, b.min_bytes.into())?)
            }
            (
                Kind::Scene,
                Resource::Scene {
                    top,
                    bases,
                    has_boxes,
                    has_position_data,
                },
            ) => {
                ensure(
                    top.device().registryID() == d.registryID()
                        && bases.iter().all(|&x| x <= 0xffffff),
                    "scene device or instance base",
                )?;
                ensure(
                    !has_boxes
                        || plan
                            .groups
                            .as_ref()
                            .is_some_and(|g| g.hit.iter().any(|h| h.intersection.is_some())),
                    "scene has unhandled boxes",
                )?;
                ensure(
                    !plan.triangle_positions || has_position_data,
                    "missing BLAS triangle positions",
                )?;
                rs.addAllocation(Obj::from_ref(top));
                let packed: Vec<_> = bases
                    .chunks(2)
                    .map(|p| u64::from(p[0]) | (u64::from(*p.get(1).unwrap_or(&0)) << 32))
                    .collect();
                let addr = prepared.upload(d, rs, &packed)?;
                words.push(prepared.upload(
                    d,
                    rs,
                    &[
                        handle(top.gpuResourceID())?,
                        addr,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        bases.len() as u64,
                    ],
                )?);
            }
            (Kind::Texture | Kind::StorageImage, Resource::Images(images))
                if images.len() == b.count as usize =>
            {
                for view in images {
                    words.push(image(d, rs, view, b)?);
                }
            }
            (Kind::Sampler, Resource::Samplers(states)) if states.len() == b.count as usize => {
                for s in states {
                    ensure(s.device().registryID() == d.registryID(), "sampler device")?;
                    let id = handle(s.gpuResourceID())?;
                    samplers.insert(id);
                    words.push(id);
                }
            }
            _ => {
                return Err(invalid(format!(
                    "wrong resource kind or array count for {:?}/{:?}",
                    b.set, b.binding
                )))
            }
        }
    }
    ensure(
        samplers.len() <= d.maxArgumentBufferSamplerCount(),
        "too many argument-buffer samplers",
    )?;
    ensure(
        words.len() == plan.argument_words as usize,
        "argument block extent",
    )?;
    prepared.upload(d, rs, &words)?;
    Ok(prepared)
}
