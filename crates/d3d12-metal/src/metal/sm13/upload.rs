//! One draw's allocations. Metal 4 argument tables contain addresses and IDs,
//! so keep the allocations and sampler objects alive through commit feedback.
use super::*;

pub(super) fn region(width: u32, height: u32) -> MTLRegion {
    MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width: width as usize,
            height: height as usize,
            depth: 1,
        },
    }
}

fn dimensions(w: u32, h: u32, bpp: usize, bytes: usize) -> Result<()> {
    if !(1..=16384).contains(&w)
        || !(1..=16384).contains(&h)
        || w as usize * h as usize * bpp != bytes
    {
        return Err(format!(
            "invalid or truncated {w}x{h} image ({bytes} bytes at {bpp} bytes/pixel)"
        ));
    }
    Ok(())
}

fn write(tex: &ProtocolObject<dyn MTLTexture>, level: usize, w: u32, h: u32, bytes: &[u8]) {
    // Callers have checked the exact tightly packed 4-byte format and mip size.
    unsafe {
        tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
            region(w, h),
            level,
            NonNull::from(&bytes[0]).cast(),
            w as usize * 4,
        );
    }
}

pub(super) struct Upload<'d> {
    d: &'d Device,
    pub residency: Object<dyn MTLResidencySet>,
    buffers: Vec<Object<dyn MTLBuffer>>,
    textures: Vec<Object<dyn MTLTexture>>,
    samplers: Vec<Object<dyn MTLSamplerState>>,
}

impl<'d> Upload<'d> {
    pub fn new(d: &'d Device) -> Result<Self> {
        let residency = d
            .dev
            .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
            .map_err(|e| format!("SM1–3 residency: {e}"))?;
        Ok(Self {
            d,
            residency,
            buffers: vec![],
            textures: vec![],
            samplers: vec![],
        })
    }
    pub fn buffer(&mut self, bytes: &[u8]) -> Result<u64> {
        if bytes.is_empty() || bytes.len() > self.d.dev.maxBufferLength() {
            return Err("invalid Metal upload size".into());
        }
        let buffer = unsafe {
            self.d.dev.newBufferWithBytes_length_options(
                NonNull::from(&bytes[0]).cast(),
                bytes.len(),
                MTLResourceOptions::StorageModeShared,
            )
        }
        .ok_or("Metal buffer allocation failed")?;
        self.residency
            .addAllocation(ProtocolObject::from_ref(&*buffer));
        let addr = buffer.gpuAddress();
        self.buffers.push(buffer);
        Ok(addr)
    }
    pub fn target(&mut self, target: &Target<'_>) -> Result<Object<dyn MTLTexture>> {
        if !matches!(target.format, 21 | 22) {
            return Err(format!(
                "unsupported render target D3DFORMAT {}",
                target.format
            ));
        }
        dimensions(target.width, target.height, 4, target.pixels.len())?;
        let td = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                target.width as usize,
                target.height as usize,
                false,
            )
        };
        td.setUsage(MTLTextureUsage::RenderTarget);
        td.setStorageMode(MTLStorageMode::Shared);
        let tex = self
            .d
            .dev
            .newTextureWithDescriptor(&td)
            .ok_or("Metal target allocation failed")?;
        if target.format == 22 {
            // X8 has implicit alpha one for destination blending.
            let mut opaque = target.pixels.to_vec();
            for x in opaque.chunks_exact_mut(4) {
                x[3] = 255;
            }
            write(&tex, 0, target.width, target.height, &opaque);
        } else {
            write(&tex, 0, target.width, target.height, target.pixels);
        }
        self.residency
            .addAllocation(ProtocolObject::from_ref(&*tex));
        Ok(tex)
    }
    fn sample_texture(&mut self, t: &Texture) -> Result<MTLResourceID> {
        let mut w = t.width;
        let mut h = t.height;
        if w == 0
            || h == 0
            || w > 16384
            || h > 16384
            || t.levels.is_empty()
            || t.levels.len() > 1 + w.max(h).ilog2() as usize
        {
            return Err(format!("bad s{} dimensions or mip count", t.register));
        }
        let srgb = t.sampler.srgb;
        let format = match (t.format, srgb) {
            (21 | 22, false) => MTLPixelFormat::BGRA8Unorm,
            (21 | 22, true) => MTLPixelFormat::BGRA8Unorm_sRGB,
            (32 | 33 | 50, false) => MTLPixelFormat::RGBA8Unorm,
            (32 | 33 | 50, true) => MTLPixelFormat::RGBA8Unorm_sRGB,
            (f, _) => return Err(format!("unsupported s{} texture D3DFORMAT {f}", t.register)),
        };
        let td = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format, w as usize, h as usize, false,
            )
        };
        unsafe {
            td.setMipmapLevelCount(t.levels.len());
        }
        td.setStorageMode(MTLStorageMode::Shared);
        td.setUsage(MTLTextureUsage::ShaderRead);
        let tex = self
            .d
            .dev
            .newTextureWithDescriptor(&td)
            .ok_or("Metal texture allocation failed")?;
        for (level, data) in t.levels.iter().enumerate() {
            dimensions(w, h, if t.format == 50 { 1 } else { 4 }, data.len())?;
            match t.format {
                50 => {
                    let rgba: Vec<_> = data.iter().flat_map(|&l| [l, l, l, 255]).collect();
                    write(&tex, level, w, h, &rgba);
                }
                22 | 33 => {
                    let mut opaque = data.clone();
                    for x in opaque.chunks_exact_mut(4) {
                        x[3] = 255;
                    }
                    write(&tex, level, w, h, &opaque);
                }
                _ => write(&tex, level, w, h, data),
            }
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
        self.residency
            .addAllocation(ProtocolObject::from_ref(&*tex));
        let id = tex.gpuResourceID();
        self.textures.push(tex);
        Ok(id)
    }
    fn sampler(&mut self, s: Sampler) -> Result<MTLResourceID> {
        let address = |v| match v {
            1 => Ok(MTLSamplerAddressMode::Repeat),
            2 => Ok(MTLSamplerAddressMode::MirrorRepeat),
            3 => Ok(MTLSamplerAddressMode::ClampToEdge),
            _ => Err(format!("unsupported D3DTEXTUREADDRESS {v}")),
        };
        let filter = |v| match v {
            1 => Ok(MTLSamplerMinMagFilter::Nearest),
            2 => Ok(MTLSamplerMinMagFilter::Linear),
            _ => Err(format!("unsupported min/mag filter {v}")),
        };
        let desc = MTLSamplerDescriptor::new();
        desc.setSupportArgumentBuffers(true);
        desc.setSAddressMode(address(s.address[0])?);
        desc.setTAddressMode(address(s.address[1])?);
        desc.setMinFilter(filter(s.min)?);
        desc.setMagFilter(filter(s.mag)?);
        desc.setMipFilter(match s.mip {
            0 => MTLSamplerMipFilter::NotMipmapped,
            1 => MTLSamplerMipFilter::Nearest,
            2 => MTLSamplerMipFilter::Linear,
            v => return Err(format!("unsupported mip filter {v}")),
        });
        let state = self
            .d
            .dev
            .newSamplerStateWithDescriptor(&desc)
            .ok_or("Metal sampler allocation failed")?;
        let id = state.gpuResourceID();
        self.samplers.push(state);
        Ok(id)
    }
    pub fn table(
        &mut self,
        stage: &Stage<'_>,
        streams: &[Stream],
    ) -> Result<Object<dyn MTL4ArgumentTable>> {
        let bindings = &stage.shader.translation.bindings;
        if stage.constants.len() != bindings.constant_bytes() {
            return Err(format!(
                "expected {} constant bytes, got {}",
                bindings.constant_bytes(),
                stage.constants.len()
            ));
        }
        if stage.textures.len() != bindings.samplers.len() {
            return Err("texture count does not match shader".into());
        }
        let desc = MTL4ArgumentTableDescriptor::new();
        desc.setMaxBufferBindCount(sm::FIRST_VERTEX_BUFFER + 16);
        desc.setMaxTextureBindCount(16);
        desc.setMaxSamplerStateBindCount(16);
        desc.setInitializeBindings(true);
        let table = self
            .d
            .dev
            .newArgumentTableWithDescriptor_error(&desc)
            .map_err(|e| format!("SM1–3 argument table: {e}"))?;
        if !stage.constants.is_empty() {
            unsafe {
                table.setAddress_atIndex(self.buffer(&stage.constants)?, sm::CONSTANT_BUFFER)
            };
        }
        // Geometry::descriptor has checked all stream slots and fetch extents.
        for s in streams {
            unsafe {
                table.setAddress_atIndex(
                    self.buffer(&s.bytes)?,
                    sm::FIRST_VERTEX_BUFFER + s.slot as usize,
                )
            };
        }
        for binding in &bindings.samplers {
            if binding.dimension != sm::Dimension::D2 {
                return Err(format!(
                    "draw needs a 2D texture, s{} is {:?}",
                    binding.register, binding.dimension
                ));
            }
            let n = binding.register as usize;
            let t = stage
                .textures
                .iter()
                .find(|t| t.register == binding.register)
                .ok_or_else(|| format!("missing s{n}"))?;
            // The translator bounds vertex samplers to 4 and pixel samplers to 16.
            unsafe {
                table.setTexture_atIndex(self.sample_texture(t)?, n);
                table.setSamplerState_atIndex(self.sampler(t.sampler)?, n);
            }
        }
        Ok(table)
    }
}
