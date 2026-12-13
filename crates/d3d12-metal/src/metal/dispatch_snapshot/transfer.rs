//! GPU copies shared by recording and replay. Padding in staging never enters
//! the file or comparison. Private resources are never read through CPU mirrors.

use super::MAX_IMAGE;
use crate::layout::{copyable_footprints, SubresourceLayout};
use crate::metal::{
    device,
    resource::{Backing, MtlBuffer},
};
use crate::types::{dim, resource_flags, ResourceDesc};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;

pub(super) type Encoder = ProtocolObject<dyn MTL4ComputeCommandEncoder>;

/// Own a staging allocation and its residency until the final GPU user completes.
pub(super) struct Shared(pub Retained<MtlBuffer>);

impl Shared {
    pub fn new(size: usize) -> Result<Self, String> {
        let d = device().ok_or("no Metal device")?;
        let b = d
            .dev
            .newBufferWithLength_options(
                size,
                MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeUntracked,
            )
            .ok_or_else(|| format!("could not allocate {size} staging bytes"))?;
        d.add_resident(ProtocolObject::from_ref(&*b));
        Ok(Self(b))
    }

    pub fn upload(bytes: &[u8]) -> Result<Self, String> {
        let mut buf = Self::new(bytes.len())?;
        buf.write().copy_from_slice(bytes);
        Ok(buf)
    }

    // Called only before encoding any GPU users of this fresh buffer.
    fn write(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.0.contents().as_ptr().cast(), self.0.length()) }
    }

    /// SAFETY: all GPU writers must have finished and stay excluded through the read.
    pub unsafe fn read(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.0.contents().as_ptr().cast(), self.0.length()) }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        if let Some(d) = device() {
            d.remove_resident(ProtocolObject::from_ref(&*self.0));
        }
    }
}

pub(super) struct Footprint {
    pub staging_size: usize,
    pub packed_size: usize,
    mips: usize,
    levels: Vec<SubresourceLayout>,
}

// Preserve only depth formats with a one-to-one mapping of every logical
// byte. D24 storage is expanded by the renderer, so a D32 blit could not
// establish a D24 resource image. Do not include the unused X24 bits of D32S8.
pub(super) fn depth_format(d: &ResourceDesc) -> Option<MTLPixelFormat> {
    if d.Dimension != dim::TEXTURE2D
        || d.Flags & resource_flags::ALLOW_DEPTH_STENCIL == 0
        || d.Flags & (resource_flags::ALLOW_UNORDERED_ACCESS | resource_flags::DENY_SHADER_RESOURCE) != 0
    {
        return None;
    }
    match d.Format {
        53 | 55 => Some(MTLPixelFormat::Depth16Unorm),
        39 | 40 => Some(MTLPixelFormat::Depth32Float),
        19 | 20 => Some(MTLPixelFormat::Depth32Float_Stencil8),
        _ => None,
    }
}

impl Footprint {
    pub fn new(d: &ResourceDesc) -> Result<Self, String> {
        if d.Width == 0 || d.Flags & resource_flags::RAYTRACING_ACCELERATION_STRUCTURE != 0 {
            return Err("empty or acceleration-structure resource".into());
        }
        if d.is_buffer() {
            if d.Width > MAX_IMAGE as u64 || d.Height != 1 || d.DepthOrArraySize != 1 || d.Format != 0 {
                return Err(format!("oversized or invalid buffer {d:?}"));
            }
            return Ok(Self {
                staging_size: d.Width as usize,
                packed_size: d.Width as usize,
                mips: 1,
                levels: vec![],
            });
        }
        let fi = crate::format::info(d.Format);
        let color =
            d.Flags & resource_flags::ALLOW_DEPTH_STENCIL == 0 && !fi.is_depth_stencil() && fi.planes == 1;
        let volume = d.Dimension == dim::TEXTURE3D;
        // The renderer stores D3D lines as height-one 2D textures. Keep
        // this extension to the verified shared-exponent SRV and its array.
        let line = d.Dimension == dim::TEXTURE1D && d.Height == 1 && d.Format == 67;
        let limit = if volume { 2048 } else { 16384 };
        if !(volume || line || d.Dimension == dim::TEXTURE2D)
            || d.Width > u64::from(limit)
            || !(1..=limit).contains(&d.Height)
            || !(1..=2048).contains(&d.DepthOrArraySize)
            || d.SampleCount != 1
            || d.SampleQuality != 0
            || d.mip_levels() > 64 - d.Width.max(d.Height as u64).max(d.depth() as u64).leading_zeros()
            || (!color && depth_format(d).is_none())
            || fi.mtl == MTLPixelFormat::Invalid
            // BC6H volumes use one independently pitched block grid
            // per Z slice. Other compressed volumes remain unqualified.
            || !((fi.is_bc() && (!volume || matches!(d.Format, 94..=96)))
                || (fi.block_w, fi.block_h) == (1, 1))
        {
            return Err(format!(
                "unsupported texture (need single-sample 1D RGB9E5, 2D or 3D color, 2D D16, D32 or D32S8): {d:?}"
            ));
        }
        let (levels, size) =
            copyable_footprints(d, 0, d.subresource_count(), 0).ok_or("invalid texture layout")?;
        if size == 0 || size > MAX_IMAGE as u64 {
            return Err(format!("texture staging size {size} outside budget"));
        }
        let packed_size = levels
            .iter()
            .map(|l| l.footprint.depth as usize * l.num_rows as usize * l.row_size as usize)
            .sum();
        Ok(Self { staging_size: size as usize, packed_size, mips: d.mip_levels() as usize, levels })
    }

    fn rows(&self, mut visit: impl FnMut(std::ops::Range<usize>, std::ops::Range<usize>)) {
        if self.levels.is_empty() {
            return visit(0..self.packed_size, 0..self.packed_size);
        }
        let mut packed = 0;
        for l in &self.levels {
            let n = l.row_size as usize;
            // Each Z plane follows the preceding plane's final padded row.
            for y in 0..l.num_rows as usize * l.footprint.depth as usize {
                let start = l.footprint.offset as usize + y * l.footprint.row_pitch as usize;
                visit(start..start + n, packed..packed + n);
                packed += n;
            }
        }
    }

    /// Compare exactly the bytes produced by download, without packing
    /// the staging allocation. Texture rows can have pitch and mip padding.
    pub fn matches(&self, staged: &[u8], expected: &[u8]) -> bool {
        if staged.len() < self.staging_size || expected.len() != self.packed_size {
            return false;
        }
        let mut equal = true;
        let mut compared = 0;
        self.rows(|s, p| {
            equal = equal && p.start == compared && staged[s] == expected[p.clone()];
            compared = p.end;
        });
        equal && compared == self.packed_size
    }

    pub fn upload(&self, bytes: &[u8]) -> Result<Shared, String> {
        if bytes.len() != self.packed_size {
            return Err("incomplete upload".into());
        }
        let mut buf = Shared::new(self.staging_size)?;
        let dst = buf.write();
        self.rows(|s, p| dst[s].copy_from_slice(&bytes[p]));
        Ok(buf)
    }

    /// SAFETY: see Shared::read.
    pub unsafe fn download(&self, buf: &Shared) -> Vec<u8> {
        let src = unsafe { buf.read() };
        let mut bytes = Vec::with_capacity(self.packed_size);
        self.rows(|s, _| bytes.extend_from_slice(&src[s]));
        bytes
    }

    // Both directions use exactly the same footprints, including sub-block
    // edge mips, whose Metal copy size is the actual logical texel extent.
    pub fn copy(&self, e: &Encoder, backing: &Backing, staging: &Shared, upload: bool) {
        let b = &*staging.0;
        match backing {
            Backing::Buffer(r) => {
                let (src, dst) = if upload { (b, &**r) } else { (&**r, b) };
                unsafe {
                    e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                        src,
                        0,
                        dst,
                        0,
                        self.staging_size,
                    )
                };
            }
            Backing::Texture(t) => {
                let origin = MTLOrigin { x: 0, y: 0, z: 0 };
                let per_plane = t.arrayLength() * self.mips;
                for (i, l) in self.levels.iter().enumerate() {
                    let (slice, mip) = ((i % per_plane) / self.mips, i % self.mips);
                    let options = crate::metal::cmdlist::plane_option(t, (i / per_plane) as u32);
                    if upload && i == per_plane {
                        // Both aspects share storage. Finish the depth writes
                        // before uploading stencil into the same subresources.
                        barrier(e, MTLStages::Blit, MTLStages::Blit);
                    }
                    let size = MTLSize {
                        width: (t.width() >> mip).max(1),
                        height: (t.height() >> mip).max(1),
                        depth: l.footprint.depth as usize,
                    };
                    let offset = l.footprint.offset as usize;
                    let pitch = l.footprint.row_pitch as usize;
                    let plane = if t.textureType() == MTLTextureType::Type3D {
                        pitch * l.num_rows as usize
                    } else {
                        0
                    };
                    unsafe {
                        if upload {
                            e.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin_options(
                                b, offset, pitch, plane, size, t, slice, mip, origin, options);
                        } else {
                            e.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage_options(
                                t, slice, mip, origin, size, b, offset, pitch, plane, options);
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn barrier(e: &Encoder, after: MTLStages, before: MTLStages) {
    e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
        after,
        before,
        MTL4VisibilityOptions::Device,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_comparison_covers_every_logical_byte_and_excludes_padding() {
        for desc in [
            ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 19,
                Height: 1,
                DepthOrArraySize: 1,
                SampleCount: 1,
                ..Default::default()
            },
            ResourceDesc {
                Dimension: dim::TEXTURE3D,
                Width: 8,
                Height: 8,
                DepthOrArraySize: 2,
                MipLevels: 4,
                Format: 95,
                SampleCount: 1,
                ..Default::default()
            },
            ResourceDesc {
                Dimension: dim::TEXTURE2D,
                Width: 8,
                Height: 4,
                DepthOrArraySize: 2,
                MipLevels: 2,
                Format: 19,
                SampleCount: 1,
                Flags: resource_flags::ALLOW_DEPTH_STENCIL,
                ..Default::default()
            },
        ] {
            let f = Footprint::new(&desc).unwrap();
            let mut staged = vec![0x55; f.staging_size];
            let mut expected = (0..f.packed_size).map(|i| i as u8).collect::<Vec<_>>();
            f.rows(|s, p| staged[s].copy_from_slice(&expected[p]));
            assert!(f.matches(&staged, &expected));
            assert!(!f.matches(&staged[1..], &expected));
            assert!(!f.matches(&staged, &expected[1..]));
            expected.push(0);
            assert!(!f.matches(&staged, &expected));
            expected.pop();
            for i in 0..expected.len() {
                expected[i] ^= 1;
                assert!(!f.matches(&staged, &expected), "missed packed byte {i}");
                expected[i] ^= 1;
            }
            // Give all padding different contents without changing any data.
            staged.fill(0xaa);
            f.rows(|s, p| staged[s].copy_from_slice(&expected[p]));
            assert!(f.matches(&staged, &expected));
        }
    }

    #[test]
    fn decoded_color_extents_and_sub_block_depth() {
        let mut d = ResourceDesc {
            Dimension: dim::TEXTURE3D,
            Width: 8,
            Height: 8,
            DepthOrArraySize: 2,
            MipLevels: 4,
            SampleCount: 1,
            ..Default::default()
        };
        for format in 94..=96 {
            d.Format = format;
            // Two 2x2 block grids, then three single-block mips.
            assert_eq!(Footprint::new(&d).unwrap().packed_size, 11 * 16);
        }
        d.Format = 98;
        assert!(Footprint::new(&d).is_err());
        d.Dimension = dim::TEXTURE1D;
        d.Format = 67;
        assert!(Footprint::new(&d).is_err());
        d.Height = 1;
        assert_eq!(Footprint::new(&d).unwrap().packed_size, 2 * (8 + 4 + 2 + 1) * 4);
        d.Format = 95;
        assert!(Footprint::new(&d).is_err());
    }

    #[test]
    fn depth_images_pack_both_aspects_without_x24_or_pitch_padding() {
        let mut d = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 8,
            Height: 4,
            DepthOrArraySize: 2,
            MipLevels: 2,
            Format: 19,
            SampleCount: 1,
            Flags: resource_flags::ALLOW_DEPTH_STENCIL,
            ..Default::default()
        };
        let texels = (8 * 4 + 4 * 2) * 2;
        let f = Footprint::new(&d).unwrap();
        assert_eq!(f.levels.len(), 8);
        assert_eq!(f.packed_size, texels * 5);
        d.Format = 39;
        assert_eq!(Footprint::new(&d).unwrap().packed_size, texels * 4);
        d.Format = 44;
        assert!(Footprint::new(&d).is_err());
        d.Format = 19;
        d.SampleCount = 4;
        assert!(Footprint::new(&d).is_err());
    }

    #[test]
    fn pack_only_logical_rows_including_small_compressed_mips() {
        // BC1, two slices. Each has 2x2 blocks, then two single-block mips.
        let mut d = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 8,
            Height: 8,
            DepthOrArraySize: 2,
            MipLevels: 3,
            Format: 71,
            SampleCount: 1,
            ..Default::default()
        };
        let f = Footprint::new(&d).unwrap();
        assert_eq!(f.packed_size, 96);
        let mut next = 0;
        let mut end = 0;
        f.rows(|staged, packed| {
            assert!(staged.start >= end && staged.end <= f.staging_size);
            assert_eq!(packed.start, next);
            assert_eq!(staged.len(), packed.len());
            next = packed.end;
            end = staged.end;
        });
        assert_eq!(next, f.packed_size);
        d.SampleCount = 4;
        assert!(Footprint::new(&d).is_err());
        d.SampleCount = 1;
        d.Width = 16384;
        d.Height = 16384;
        d.Format = 2;
        assert!(Footprint::new(&d).is_err());
    }
}
