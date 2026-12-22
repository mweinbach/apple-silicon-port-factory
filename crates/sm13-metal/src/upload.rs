//! Pooled per-draw upload and Metal 4 object cache for SM1–3 draws.
//! Reuses a device-resident [`metal_core::upload::PooledUploadRing`], two
//! `MTL4ArgumentTable`s, `MTLSamplerState`s, the render target texture, and
//! sampled textures through `Device::residency` instead of allocating a fresh
//! `MTLResidencySet` and Metal objects on every draw.
use super::*;
use metal_core::upload::PooledUploadRing;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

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

fn write_bpp(
    tex: &ProtocolObject<dyn MTLTexture>,
    level: usize,
    w: u32,
    h: u32,
    bpp: usize,
    bytes: &[u8],
) {
    unsafe {
        tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
            region(w, h),
            level,
            NonNull::from(&bytes[0]).cast(),
            w as usize * bpp,
        );
    }
}

type SamplerKey = ([u32; 2], u32, u32, u32);
type TexKey = (u32, u32, usize, usize, u8);

struct Pool {
    ring: PooledUploadRing,
    tables: Option<[Object<dyn MTL4ArgumentTable>; 2]>,
    samplers: HashMap<SamplerKey, Object<dyn MTLSamplerState>>,
    rt: Option<(u32, u32, Object<dyn MTLTexture>)>,
    free_textures: Vec<(TexKey, Object<dyn MTLTexture>)>,
}
unsafe impl Send for Pool {}

fn pool() -> &'static Mutex<Pool> {
    static P: OnceLock<Mutex<Pool>> = OnceLock::new();
    P.get_or_init(|| {
        Mutex::new(Pool {
            ring: PooledUploadRing::empty(),
            tables: None,
            samplers: HashMap::new(),
            rt: None,
            free_textures: Vec::new(),
        })
    })
}

fn make_table(d: &Device) -> Result<Object<dyn MTL4ArgumentTable>> {
    let desc = MTL4ArgumentTableDescriptor::new();
    desc.setMaxBufferBindCount(sm::FIRST_VERTEX_BUFFER + 16);
    desc.setMaxTextureBindCount(16);
    desc.setMaxSamplerStateBindCount(16);
    desc.setInitializeBindings(true);
    d.dev
        .newArgumentTableWithDescriptor_error(&desc)
        .map_err(|e| format!("SM1–3 argument table: {e}"))
}

pub(super) struct Upload {
    d: &'static Device,
    guard: MutexGuard<'static, Pool>,
    in_use_textures: Vec<(TexKey, Object<dyn MTLTexture>)>,
}

impl Drop for Upload {
    fn drop(&mut self) {
        self.guard.ring.reset_sync();
        for item in self.in_use_textures.drain(..) {
            if self.guard.free_textures.len() < 16 {
                self.guard.free_textures.push(item);
            } else {
                self.d.remove_resident(ProtocolObject::from_ref(&*item.1));
            }
        }
    }
}

impl Upload {
    pub fn acquire(d: &'static Device) -> Result<Self> {
        let mut guard = pool().lock().unwrap();
        if guard.tables.is_none() {
            guard.tables = Some([make_table(d)?, make_table(d)?]);
        }
        guard.ring.reset_sync();
        Ok(Self {
            d,
            guard,
            in_use_textures: Vec::new(),
        })
    }

    pub fn buffer(&mut self, bytes: &[u8]) -> Result<u64> {
        if bytes.is_empty() || bytes.len() > self.d.dev.maxBufferLength() {
            return Err("invalid Metal upload size".into());
        }
        self.guard.ring.alloc_addr(self.d, bytes, 16)
    }

    pub fn target(&mut self, target: &Target<'_>) -> Result<Object<dyn MTLTexture>> {
        // Pipeline selection has already restricted the target to A8 or X8.
        dimensions(target.width, target.height, 4, target.pixels.len())?;
        let reuse = self
            .guard
            .rt
            .as_ref()
            .filter(|(w, h, _)| *w == target.width && *h == target.height)
            .map(|(_, _, t)| t.clone());
        let tex = if let Some(t) = reuse {
            t
        } else {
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
            td.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
            let t = self
                .d
                .dev
                .newTextureWithDescriptor(&td)
                .ok_or("Metal target allocation failed")?;
            self.d.add_resident(ProtocolObject::from_ref(&*t));
            if let Some((_, _, old)) = self.guard.rt.replace((target.width, target.height, t.clone()))
            {
                self.d.remove_resident(ProtocolObject::from_ref(&*old));
            }
            t
        };
        if target.format == 22 {
            // X8 has implicit alpha one for destination blending.
            let mut opaque = target.pixels.to_vec();
            for x in opaque.chunks_exact_mut(4) {
                x[3] = 255;
            }
            write_bpp(&tex, 0, target.width, target.height, 4, &opaque);
        } else {
            write_bpp(&tex, 0, target.width, target.height, 4, target.pixels);
        }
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
        let (format, bpp, swizzle_tag, swizzle) = match (t.format, srgb) {
            (21, false) => (MTLPixelFormat::BGRA8Unorm, 4, 0u8, None),
            (21, true) => (MTLPixelFormat::BGRA8Unorm_sRGB, 4, 0, None),
            (22, false) => (
                MTLPixelFormat::BGRA8Unorm,
                4,
                1,
                Some(MTLTextureSwizzleChannels {
                    red: MTLTextureSwizzle::Red,
                    green: MTLTextureSwizzle::Green,
                    blue: MTLTextureSwizzle::Blue,
                    alpha: MTLTextureSwizzle::One,
                }),
            ),
            (22, true) => (
                MTLPixelFormat::BGRA8Unorm_sRGB,
                4,
                1,
                Some(MTLTextureSwizzleChannels {
                    red: MTLTextureSwizzle::Red,
                    green: MTLTextureSwizzle::Green,
                    blue: MTLTextureSwizzle::Blue,
                    alpha: MTLTextureSwizzle::One,
                }),
            ),
            (32, false) => (MTLPixelFormat::RGBA8Unorm, 4, 0, None),
            (32, true) => (MTLPixelFormat::RGBA8Unorm_sRGB, 4, 0, None),
            (33, false) => (
                MTLPixelFormat::RGBA8Unorm,
                4,
                1,
                Some(MTLTextureSwizzleChannels {
                    red: MTLTextureSwizzle::Red,
                    green: MTLTextureSwizzle::Green,
                    blue: MTLTextureSwizzle::Blue,
                    alpha: MTLTextureSwizzle::One,
                }),
            ),
            (33, true) => (
                MTLPixelFormat::RGBA8Unorm_sRGB,
                4,
                1,
                Some(MTLTextureSwizzleChannels {
                    red: MTLTextureSwizzle::Red,
                    green: MTLTextureSwizzle::Green,
                    blue: MTLTextureSwizzle::Blue,
                    alpha: MTLTextureSwizzle::One,
                }),
            ),
            (50, false) => (
                MTLPixelFormat::R8Unorm,
                1,
                2,
                Some(MTLTextureSwizzleChannels {
                    red: MTLTextureSwizzle::Red,
                    green: MTLTextureSwizzle::Red,
                    blue: MTLTextureSwizzle::Red,
                    alpha: MTLTextureSwizzle::One,
                }),
            ),
            (50, true) => (
                MTLPixelFormat::R8Unorm_sRGB,
                1,
                2,
                Some(MTLTextureSwizzleChannels {
                    red: MTLTextureSwizzle::Red,
                    green: MTLTextureSwizzle::Red,
                    blue: MTLTextureSwizzle::Red,
                    alpha: MTLTextureSwizzle::One,
                }),
            ),
            (f, _) => return Err(format!("unsupported s{} texture D3DFORMAT {f}", t.register)),
        };
        let key: TexKey = (w, h, t.levels.len(), format.0, swizzle_tag);
        let tex = if let Some(pos) = self.guard.free_textures.iter().position(|(k, _)| *k == key) {
            self.guard.free_textures.swap_remove(pos).1
        } else {
            let td = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    format, w as usize, h as usize, false,
                )
            };
            unsafe {
                td.setMipmapLevelCount(t.levels.len());
            }
            td.setStorageMode(MTLStorageMode::Shared);
            td.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
            td.setUsage(MTLTextureUsage::ShaderRead);
            if let Some(sw) = swizzle {
                td.setSwizzle(sw);
            }
            let tex = self
                .d
                .dev
                .newTextureWithDescriptor(&td)
                .ok_or("Metal texture allocation failed")?;
            self.d.add_resident(ProtocolObject::from_ref(&*tex));
            tex
        };
        for (level, data) in t.levels.iter().enumerate() {
            if let Err(e) = dimensions(w, h, bpp, data.len()) {
                self.in_use_textures.push((key, tex));
                return Err(e);
            }
            write_bpp(&tex, level, w, h, bpp, data);
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
        let id = tex.gpuResourceID();
        self.in_use_textures.push((key, tex));
        Ok(id)
    }

    fn sampler(&mut self, s: Sampler) -> Result<MTLResourceID> {
        let key: SamplerKey = (s.address, s.min, s.mag, s.mip);
        if let Some(cached) = self.guard.samplers.get(&key) {
            return Ok(cached.gpuResourceID());
        }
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
        if self.guard.samplers.len() < 128 {
            self.guard.samplers.insert(key, state);
        }
        Ok(id)
    }

    pub fn table(
        &mut self,
        slot_idx: usize,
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
        let table = self.guard.tables.as_ref().unwrap()[slot_idx].clone();
        if !stage.constants.is_empty() {
            let addr = self.buffer(&stage.constants)?;
            unsafe { table.setAddress_atIndex(addr, sm::CONSTANT_BUFFER) };
        }
        // Geometry::descriptor has checked all stream slots and fetch extents.
        for s in streams {
            let addr = self.buffer(&s.bytes)?;
            unsafe { table.setAddress_atIndex(addr, sm::FIRST_VERTEX_BUFFER + s.slot as usize) };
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
            let tid = self.sample_texture(t)?;
            let sid = self.sampler(t.sampler)?;
            unsafe {
                table.setTexture_atIndex(tid, n);
                table.setSamplerState_atIndex(sid, n);
            }
        }
        Ok(table)
    }
}
