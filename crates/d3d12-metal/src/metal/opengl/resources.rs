use super::*;
use std::collections::BTreeMap;

/// A complete single-level GL_TEXTURE_2D. Values are GL enumerants.
pub struct Texture<'a> {
    pub width: u32,
    pub height: u32,
    pub pixels: &'a [u8],
    pub wrap: [u32; 2],
    pub min_filter: u32,
    pub mag_filter: u32,
}

/// Caller snapshots. A writable block must not alias another binding. Every
/// stage gets its own argument table since equal slot numbers are independent.
#[derive(Default)]
pub struct Resources<'a> {
    pub uniforms: BTreeMap<&'a str, &'a [u32; 16]>,
    pub textures: BTreeMap<u32, Texture<'a>>,
    /// (storage, GL binding index) to visible bytes.
    pub blocks: BTreeMap<(bool, u32), &'a [u8]>,
}

pub(super) fn words(v: &[u32]) -> &[u8] {
    // All bytes of the integer slice are initialized. Apple targets are little endian.
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast(), std::mem::size_of_val(v)) }
}

pub(super) fn region(width: u32, height: u32) -> MTLRegion {
    MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: size([width, height, 1]),
    }
}

pub(super) struct Upload<'a> {
    device: &'a Device,
    resident: Object<dyn MTLResidencySet>,
    buffers: Vec<Object<dyn MTLBuffer>>,
    textures: Vec<Object<dyn MTLTexture>>,
    samplers: Vec<Object<dyn MTLSamplerState>>,
    writes: Vec<(u32, Object<dyn MTLBuffer>)>,
}

impl<'a> Upload<'a> {
    pub fn new(device: &'a Device) -> Result<Self> {
        let resident = device
            .dev
            .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
            .map_err(|e| e.to_string())?;
        Ok(Self {
            device,
            resident,
            buffers: Vec::new(),
            textures: Vec::new(),
            samplers: Vec::new(),
            writes: Vec::new(),
        })
    }

    pub fn buffer(&mut self, bytes: &[u8]) -> Result<Object<dyn MTLBuffer>> {
        if bytes.is_empty() || bytes.len() > self.device.dev.maxBufferLength() {
            return Err("invalid Metal buffer length".into());
        }
        let b = unsafe {
            self.device.dev.newBufferWithBytes_length_options(
                NonNull::from(&bytes[0]).cast(),
                bytes.len(),
                MTLResourceOptions::StorageModeShared,
            )
        }
        .ok_or("Metal buffer allocation failed")?;
        self.resident.addAllocation(ProtocolObject::from_ref(&*b));
        self.buffers.push(b.clone());
        Ok(b)
    }

    pub fn image(
        &mut self,
        width: u32,
        height: u32,
        bytes: &[u8],
        usage: MTLTextureUsage,
    ) -> Result<Object<dyn MTLTexture>> {
        if !(1..=16384).contains(&width)
            || !(1..=16384).contains(&height)
            || bytes.len() != width as usize * height as usize * 4
        {
            return Err(format!("invalid {width}x{height} RGBA8 image"));
        }
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RGBA8Unorm,
                width as usize,
                height as usize,
                false,
            )
        };
        desc.setUsage(usage);
        desc.setStorageMode(MTLStorageMode::Shared);
        let tex = self
            .device
            .dev
            .newTextureWithDescriptor(&desc)
            .ok_or("Metal texture allocation failed")?;
        unsafe {
            tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(width, height),
                0,
                NonNull::from(&bytes[0]).cast(),
                width as usize * 4,
            );
        }
        self.resident.addAllocation(ProtocolObject::from_ref(&*tex));
        self.textures.push(tex.clone());
        Ok(tex)
    }

    fn sampler(&mut self, t: &Texture<'_>) -> Result<MTLResourceID> {
        let wrap = |v| match v {
            0x2901 => Ok(MTLSamplerAddressMode::Repeat),
            0x812f => Ok(MTLSamplerAddressMode::ClampToEdge),
            0x8370 => Ok(MTLSamplerAddressMode::MirrorRepeat),
            _ => Err(format!("unsupported GL texture wrap {v:#x}")),
        };
        let filter = |v| match v {
            0x2600 => Ok(MTLSamplerMinMagFilter::Nearest),
            0x2601 => Ok(MTLSamplerMinMagFilter::Linear),
            _ => Err(format!(
                "unsupported GL filter {v:#x}, select GL_NEAREST or GL_LINEAR without mipmaps"
            )),
        };
        let desc = MTLSamplerDescriptor::new();
        desc.setSupportArgumentBuffers(true);
        desc.setSAddressMode(wrap(t.wrap[0])?);
        desc.setTAddressMode(wrap(t.wrap[1])?);
        desc.setMinFilter(filter(t.min_filter)?);
        desc.setMagFilter(filter(t.mag_filter)?);
        desc.setMipFilter(MTLSamplerMipFilter::NotMipmapped);
        let sampler = self
            .device
            .dev
            .newSamplerStateWithDescriptor(&desc)
            .ok_or("Metal sampler allocation failed")?;
        let id = sampler.gpuResourceID();
        self.samplers.push(sampler);
        Ok(id)
    }

    pub fn table(
        &mut self,
        stage: &gl::StageMetadata,
        r: &Resources<'_>,
    ) -> Result<Object<dyn MTL4ArgumentTable>> {
        let desc = MTL4ArgumentTableDescriptor::new();
        desc.setInitializeBindings(true);
        desc.setMaxBufferBindCount(31);
        desc.setMaxTextureBindCount(8);
        desc.setMaxSamplerStateBindCount(8);
        let table = self
            .device
            .dev
            .newArgumentTableWithDescriptor_error(&desc)
            .map_err(|e| e.to_string())?;
        // Stage metadata was validated at link, including slot and size indices.
        for u in &stage.uniforms {
            let name = u.uniform.name.as_str();
            let value = *r
                .uniforms
                .get(name)
                .ok_or_else(|| format!("missing uniform {name}"))?;
            if let Some(slot) = u.sampler {
                let t = r
                    .textures
                    .get(&value[0])
                    .ok_or_else(|| format!("missing texture unit {} for {name}", value[0]))?;
                let tex = self.image(t.width, t.height, t.pixels, MTLTextureUsage::ShaderRead)?;
                let sampler = self.sampler(t)?;
                unsafe {
                    table.setTexture_atIndex(tex.gpuResourceID(), u.slot.into());
                    table.setSamplerState_atIndex(sampler, slot.into());
                }
            } else {
                let addr = self.buffer(words(value))?.gpuAddress();
                unsafe {
                    table.setAddress_atIndex(addr, u.slot.into());
                }
            }
        }
        let mut sizes = vec![0u32; stage.sizes_words as usize];
        for b in &stage.blocks {
            let bytes = *r
                .blocks
                .get(&(b.storage, b.binding))
                .ok_or_else(|| format!("missing block {} at binding {}", b.name, b.binding))?;
            let len = u32::try_from(bytes.len()).map_err(|_| "block exceeds 32-bit size table")?;
            if len < b.min_bytes || len % 4 != 0 {
                return Err(format!(
                    "block {} needs at least {} bytes and whole words, got {len}",
                    b.name, b.min_bytes
                ));
            }
            if let Some(i) = b.size_index {
                sizes[i as usize] = len;
            }
            let buf = self.buffer(bytes)?;
            unsafe {
                table.setAddress_atIndex(buf.gpuAddress(), b.slot.into());
            }
            if b.writable {
                self.writes.push((b.binding, buf));
            }
        }
        if !sizes.is_empty() {
            let addr = self.buffer(words(&sizes))?.gpuAddress();
            unsafe {
                table.setAddress_atIndex(addr, gl::SIZES_BUFFER.into());
            }
        }
        Ok(table)
    }

    pub fn run(
        &self,
        encode: impl FnOnce(&ProtocolObject<dyn MTL4CommandBuffer>) -> Result<()>,
    ) -> Result<()> {
        self.resident.commit();
        let queue = self
            .device
            .dev
            .newMTL4CommandQueue()
            .ok_or("Metal 4 command queue")?;
        let alloc = self
            .device
            .dev
            .newCommandAllocator()
            .ok_or("Metal 4 allocator")?;
        let cb = self
            .device
            .dev
            .newCommandBuffer()
            .ok_or("Metal 4 command buffer")?;
        cb.beginCommandBufferWithAllocator(&alloc);
        cb.useResidencySet(&self.resident);
        let result = encode(&cb);
        cb.endCommandBuffer();
        result?;
        let (tx, rx) = std::sync::mpsc::channel();
        let callback = block2::RcBlock::new(
            move |feedback: NonNull<ProtocolObject<dyn MTL4CommitFeedback>>| {
                let error = unsafe { feedback.as_ref() }.error().map(|e| e.to_string());
                let _ = tx.send(error);
            },
        );
        let opts = MTL4CommitOptions::new();
        let mut ptr = NonNull::from(&*cb);
        unsafe {
            opts.addFeedbackHandler(&*callback as *const _ as *mut _);
            #[cfg(target_os = "ios")]
            let _submission = crate::lifecycle::enter();
            #[cfg(target_os = "ios")]
            crate::lifecycle::track(&opts);
            queue.commit_count_options(NonNull::from(&mut ptr), 1, &opts);
        }
        // Tables contain raw addresses. Keep all allocations, the allocator and
        // samplers alive until completion, even when execution takes a long time.
        if let Some(e) = rx.recv().map_err(|_| "missing Metal commit feedback")? {
            return Err(format!("OpenGL GPU execution failed: {e}"));
        }
        Ok(())
    }

    pub fn outputs(&self) -> Vec<(u32, Vec<u8>)> {
        self.writes
            .iter()
            .map(|(n, b)| {
                // Only called after run succeeded. Shared buffers were initialized
                // in full, including any untouched bytes in the guest allocation.
                let bytes = unsafe {
                    std::slice::from_raw_parts(b.contents().as_ptr().cast::<u8>(), b.length())
                };
                (*n, bytes.to_vec())
            })
            .collect()
    }
}
