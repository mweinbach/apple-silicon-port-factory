use super::*;
use metal_core::upload::PooledUploadRing;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard, OnceLock};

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

type SamplerKey = ([u32; 2], u32, u32);
type TexKey = (u32, u32, usize);

struct Pool {
    ring: PooledUploadRing,
    tables: Option<[Object<dyn MTL4ArgumentTable>; 2]>,
    samplers: HashMap<SamplerKey, Object<dyn MTLSamplerState>>,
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
            free_textures: Vec::new(),
        })
    })
}

fn make_table(device: &Device) -> Result<Object<dyn MTL4ArgumentTable>> {
    let desc = MTL4ArgumentTableDescriptor::new();
    desc.setInitializeBindings(true);
    desc.setMaxBufferBindCount(31);
    desc.setMaxTextureBindCount(8);
    desc.setMaxSamplerStateBindCount(8);
    device
        .dev
        .newArgumentTableWithDescriptor_error(&desc)
        .map_err(|e| e.to_string())
}

pub(super) struct Upload {
    device: &'static Device,
    guard: MutexGuard<'static, Pool>,
    in_use_textures: Vec<(TexKey, Object<dyn MTLTexture>)>,
    writes: Vec<(u32, Object<dyn MTLBuffer>, usize, usize)>,
}

impl Drop for Upload {
    fn drop(&mut self) {
        self.writes.clear();
        self.guard.ring.reset_sync();
        for item in self.in_use_textures.drain(..) {
            if self.guard.free_textures.len() < 16 {
                self.guard.free_textures.push(item);
            } else {
                self.device.remove_resident(ProtocolObject::from_ref(&*item.1));
            }
        }
    }
}

impl Upload {
    pub fn acquire(device: &'static Device) -> Result<Self> {
        let mut guard = pool().lock().unwrap();
        if guard.tables.is_none() {
            guard.tables = Some([make_table(device)?, make_table(device)?]);
        }
        guard.ring.reset_sync();
        Ok(Self {
            device,
            guard,
            in_use_textures: Vec::new(),
            writes: Vec::new(),
        })
    }

    pub fn buffer_addr(&mut self, bytes: &[u8]) -> Result<u64> {
        if bytes.is_empty() || bytes.len() > self.device.dev.maxBufferLength() {
            return Err("invalid Metal buffer length".into());
        }
        self.guard.ring.alloc_addr(self.device, bytes, 16)
    }

    pub fn buffer_slice(&mut self, bytes: &[u8]) -> Result<(Object<dyn MTLBuffer>, usize, u64)> {
        if bytes.is_empty() || bytes.len() > self.device.dev.maxBufferLength() {
            return Err("invalid Metal buffer length".into());
        }
        self.guard.ring.alloc_bytes(self.device, bytes, 16)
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
        let key: TexKey = (width, height, usage.bits());
        let tex = if let Some(pos) = self.guard.free_textures.iter().position(|(k, _)| *k == key) {
            self.guard.free_textures.swap_remove(pos).1
        } else {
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
            desc.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
            let t = self
                .device
                .dev
                .newTextureWithDescriptor(&desc)
                .ok_or("Metal texture allocation failed")?;
            self.device.add_resident(ProtocolObject::from_ref(&*t));
            t
        };
        unsafe {
            tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(width, height),
                0,
                NonNull::from(&bytes[0]).cast(),
                width as usize * 4,
            );
        }
        self.in_use_textures.push((key, tex.clone()));
        Ok(tex)
    }

    fn sampler(&mut self, t: &Texture<'_>) -> Result<MTLResourceID> {
        let key: SamplerKey = (t.wrap, t.min_filter, t.mag_filter);
        if let Some(cached) = self.guard.samplers.get(&key) {
            return Ok(cached.gpuResourceID());
        }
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
        if self.guard.samplers.len() < 128 {
            self.guard.samplers.insert(key, sampler);
        }
        Ok(id)
    }

    pub fn table(
        &mut self,
        slot_idx: usize,
        stage: &gl::StageMetadata,
        r: &Resources<'_>,
    ) -> Result<Object<dyn MTL4ArgumentTable>> {
        let table = self.guard.tables.as_ref().unwrap()[slot_idx].clone();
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
                let addr = self.buffer_addr(words(value))?;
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
            if b.writable {
                let (buf, off, va) = self.buffer_slice(bytes)?;
                unsafe {
                    table.setAddress_atIndex(va, b.slot.into());
                }
                self.writes.push((b.binding, buf, off, bytes.len()));
            } else {
                let va = self.buffer_addr(bytes)?;
                unsafe {
                    table.setAddress_atIndex(va, b.slot.into());
                }
            }
        }
        if !sizes.is_empty() {
            let addr = self.buffer_addr(words(&sizes))?;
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
        self.device.run_sync_resident("OpenGL", encode)
    }

    pub fn outputs(&self) -> Vec<(u32, Vec<u8>)> {
        self.writes
            .iter()
            .map(|(n, b, off, len)| {
                // Only called after run succeeded. Shared buffers were initialized
                // in full, including any untouched bytes in the guest allocation.
                let bytes = unsafe {
                    std::slice::from_raw_parts(b.contents().as_ptr().cast::<u8>().add(*off), *len)
                };
                (*n, bytes.to_vec())
            })
            .collect()
    }
}
