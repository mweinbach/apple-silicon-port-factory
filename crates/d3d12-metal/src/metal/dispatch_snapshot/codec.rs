//! Version 1, little endian with no native struct padding or machine pointers.
//! This is a self-contained local debugging artifact containing executable
//! shaders. The hash catches damage. Only replay trusted captures.

use super::*;
use crate::metal::m41::{ContentionRelief, ForwardProgressUsage};
use dxil_metal::hash::hash128;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: &[u8; 8] = b"PFCDSP\0\x01";
const MAX_FILE: usize = MAX_STAGING + (128 << 20);

trait Wire: Sized {
    fn put(&self, out: &mut Vec<u8>);
    fn get(src: &mut &[u8]) -> Result<Self, String>;
}

fn take<'a>(src: &mut &'a [u8], n: usize) -> Result<&'a [u8], String> {
    let (head, tail) = src.split_at_checked(n).ok_or("truncated dispatch snapshot")?;
    *src = tail;
    Ok(head)
}

macro_rules! number {
    ($($t:ty),*) => {$(
        impl Wire for $t {
            fn put(&self,out:&mut Vec<u8>) {out.extend_from_slice(&self.to_le_bytes());}
            fn get(src:&mut &[u8]) -> Result<Self,String> {
                Ok(Self::from_le_bytes(take(src,std::mem::size_of::<Self>())?.try_into().unwrap()))
            }
        }
    )*};
}
number!(u8, u16, u32, u64, u128);

// Metal format and texture type identifiers are NSUInteger in the Rust bindings.
impl Wire for usize {
    fn put(&self, out: &mut Vec<u8>) {
        (*self as u64).put(out)
    }
    fn get(src: &mut &[u8]) -> Result<Self, String> {
        u64::get(src)?.try_into().map_err(|_| "index overflow".into())
    }
}

impl Wire for bool {
    fn put(&self, out: &mut Vec<u8>) {
        (*self as u8).put(out)
    }
    fn get(src: &mut &[u8]) -> Result<Self, String> {
        match u8::get(src)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("invalid flag".into()),
        }
    }
}

impl<T: Wire> Wire for Option<T> {
    fn put(&self, out: &mut Vec<u8>) {
        self.is_some().put(out);
        if let Some(value) = self {
            value.put(out);
        }
    }
    fn get(src: &mut &[u8]) -> Result<Self, String> {
        bool::get(src)?.then(|| T::get(src)).transpose()
    }
}

impl<T: Wire> Wire for (T, T) {
    fn put(&self, out: &mut Vec<u8>) {
        self.0.put(out);
        self.1.put(out)
    }
    fn get(src: &mut &[u8]) -> Result<Self, String> {
        Ok((T::get(src)?, T::get(src)?))
    }
}

impl<const N: usize> Wire for [u32; N] {
    fn put(&self, out: &mut Vec<u8>) {
        for n in self {
            n.put(out);
        }
    }
    fn get(src: &mut &[u8]) -> Result<Self, String> {
        let mut values = [0; N];
        for v in &mut values {
            *v = u32::get(src)?;
        }
        Ok(values)
    }
}

fn bytes(out: &mut Vec<u8>, b: &[u8]) {
    b.len().put(out);
    out.extend_from_slice(b);
}

impl Wire for Vec<u8> {
    fn put(&self, out: &mut Vec<u8>) {
        bytes(out, self)
    }
    fn get(src: &mut &[u8]) -> Result<Self, String> {
        let n = usize::get(src)?;
        Ok(take(src, n)?.to_vec())
    }
}

impl Wire for String {
    fn put(&self, out: &mut Vec<u8>) {
        bytes(out, self.as_bytes())
    }
    fn get(src: &mut &[u8]) -> Result<Self, String> {
        String::from_utf8(Vec::<u8>::get(src)?).map_err(|_| "invalid UTF-8".into())
    }
}

macro_rules! list {
    ($($t:ty => $limit:expr),*) => {$(
        impl Wire for Vec<$t> {
            fn put(&self,out:&mut Vec<u8>) {
                self.len().put(out);
                for v in self {v.put(out);}
            }
            fn get(src:&mut &[u8]) -> Result<Self,String> {
                let n=usize::get(src)?;
                if n>$limit {return Err("excessive snapshot count".into());}
                (0..n).map(|_|Wire::get(src)).collect()
            }
        }
    )*};
}
list!(FunctionConstant => MAX_SLOTS, Binding => MAX_BINDINGS, ResourceImage => MAX_SLOTS);

macro_rules! fields {
    ($t:ty, $($f:ident),+) => {
        impl Wire for $t {
            fn put(&self,out:&mut Vec<u8>) {$(self.$f.put(out);)+}
            fn get(src:&mut &[u8]) -> Result<Self,String> { Ok(Self {$($f:Wire::get(src)?,)+}) }
        }
    };
}

fields!(Snapshot, identity, dxil, root_signature, kernel, groups, root, bindings, resources);
fields!(
    Identity,
    recipe,
    shader,
    device_key,
    device,
    pin_tg,
    immutable,
    scheduling,
    specialization_generation,
    dispatch_index
);
fields!(Kernel, metallib, entry, threads, needs_constants, constants, tbuf_masks);
fields!(FunctionConstant, name, ty);
fields!(Placement, heap, start, end);
fields!(ResourceImage, desc, placement, before, after);
fields!(
    ResourceDesc,
    Dimension,
    Alignment,
    Width,
    Height,
    DepthOrArraySize,
    MipLevels,
    Format,
    SampleCount,
    SampleQuality,
    Layout,
    Flags
);
fields!(ViewKey, format, ty, mips, slices, swizzle, min_lod_bits);
fields!(BufferTexture, resource, view);
fields!(BufferViewKey, format, offset, elements, writable, swizzle);
fields!(ComputeSchedulingOpts, forward_progress, contention_relief, optimize_for_persistent_kernel);

impl Wire for ForwardProgressUsage {
    fn put(&self, out: &mut Vec<u8>) {
        (*self as u8).put(out)
    }
    fn get(src: &mut &[u8]) -> Result<Self, String> {
        match u8::get(src)? {
            0 => Ok(Self::Automatic),
            1 => Ok(Self::Weak),
            2 => Ok(Self::SimdGroupParallel),
            _ => Err("invalid forward progress setting".into()),
        }
    }
}

impl Wire for ContentionRelief {
    fn put(&self, out: &mut Vec<u8>) {
        (*self as u8).put(out)
    }
    fn get(src: &mut &[u8]) -> Result<Self, String> {
        match u8::get(src)? {
            0 => Ok(Self::Automatic),
            1 => Ok(Self::None),
            _ => Err("invalid contention relief".into()),
        }
    }
}

impl Wire for Binding {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            Self::Embedded => 0u8.put(out),
            Self::Root { resource, offset } => {
                1u8.put(out);
                resource.put(out);
                offset.put(out);
            }
            Self::Table { index, descriptor } => {
                2u8.put(out);
                index.put(out);
                descriptor.put(out);
            }
        }
    }
    fn get(src: &mut &[u8]) -> Result<Self, String> {
        match u8::get(src)? {
            0 => Ok(Self::Embedded),
            1 => Ok(Self::Root { resource: Wire::get(src)?, offset: Wire::get(src)? }),
            2 => Ok(Self::Table { index: Wire::get(src)?, descriptor: Wire::get(src)? }),
            _ => Err("unknown binding tag".into()),
        }
    }
}

impl Wire for ViewDesc {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            Self::Default => 0u8.put(out),
            Self::Explicit(words) => {
                1u8.put(out);
                words.put(out);
            }
        }
    }
    fn get(src: &mut &[u8]) -> Result<Self, String> {
        match u8::get(src)? {
            0 => Ok(Self::Default),
            1 => Ok(Self::Explicit(Wire::get(src)?)),
            _ => Err("unknown view description tag".into()),
        }
    }
}

impl Wire for Descriptor {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            Self::ZeroFixedSrv { untouched } => {
                12u8.put(out);
                untouched.put(out);
            }
            Self::NullOtherSrv(words) => {
                13u8.put(out);
                words.put(out);
            }
            Self::OmittedTextures(n) => {
                7u8.put(out);
                n.put(out);
            }
            Self::UnwrittenTexture => 8u8.put(out),
            Self::NullTextureSrv(words) => {
                9u8.put(out);
                words.put(out);
            }
            Self::NullFixedTextureSrv(words) => {
                10u8.put(out);
                words.put(out);
            }
            Self::NullTextureUav(words) => {
                11u8.put(out);
                words.put(out);
            }
            Self::UnwrittenRaw => 6u8.put(out),
            Self::NullBufferSrv(words) => {
                5u8.put(out);
                words.put(out);
            }
            Self::Buffer { resource, offset, metadata, texture, origin } => {
                // The shorter tags remain readable for exact reference replay
                // even when there is no unique D3D view for native admission.
                (if origin.is_some() { 3u8 } else { 0u8 }).put(out);
                resource.put(out);
                offset.put(out);
                metadata.put(out);
                texture.put(out);
                if let Some(d) = origin {
                    d.put(out)
                }
            }
            Self::Texture { resource, view, metadata, origin } => {
                (if origin.is_some() { 4u8 } else { 1u8 }).put(out);
                resource.put(out);
                view.put(out);
                metadata.put(out);
                if let Some(d) = origin {
                    d.put(out)
                }
            }
            Self::Sampler(words) => {
                2u8.put(out);
                words.put(out);
            }
        }
    }
    fn get(src: &mut &[u8]) -> Result<Self, String> {
        match u8::get(src)? {
            tag @ (0 | 3) => Ok(Self::Buffer {
                resource: Wire::get(src)?,
                offset: Wire::get(src)?,
                metadata: Wire::get(src)?,
                texture: Wire::get(src)?,
                origin: (tag == 3).then(|| ViewDesc::get(src)).transpose()?,
            }),
            tag @ (1 | 4) => Ok(Self::Texture {
                resource: Wire::get(src)?,
                view: Wire::get(src)?,
                metadata: Wire::get(src)?,
                origin: (tag == 4).then(|| ViewDesc::get(src)).transpose()?,
            }),
            2 => Ok(Self::Sampler(Wire::get(src)?)),
            5 => Ok(Self::NullBufferSrv(Wire::get(src)?)),
            6 => Ok(Self::UnwrittenRaw),
            7 => Ok(Self::OmittedTextures(u32::get(src)?)),
            8 => Ok(Self::UnwrittenTexture),
            9 => Ok(Self::NullTextureSrv(Wire::get(src)?)),
            10 => Ok(Self::NullFixedTextureSrv(Wire::get(src)?)),
            11 => Ok(Self::NullTextureUav(Wire::get(src)?)),
            12 => Ok(Self::ZeroFixedSrv { untouched: Wire::get(src)? }),
            13 => Ok(Self::NullOtherSrv(Wire::get(src)?)),
            _ => Err("unknown descriptor tag".into()),
        }
    }
}

impl Snapshot {
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        let mut out = MAGIC.to_vec();
        self.put(&mut out);
        if out.len() + 16 > MAX_FILE {
            return Err("snapshot exceeds file limit".into());
        }
        hash128(&out).put(&mut out);
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        Self::decode_with_checksum(bytes).map(|(snapshot, _)| snapshot)
    }

    fn decode_with_checksum(bytes: &[u8]) -> Result<(Self, u128), String> {
        if bytes.len() > MAX_FILE || !bytes.starts_with(MAGIC) || bytes.len() < MAGIC.len() + 16 {
            return Err("invalid, oversized or unsupported dispatch snapshot (expected PFCDSP v1)".into());
        }
        let (data, mut digest) = bytes.split_at(bytes.len() - 16);
        let checksum = u128::get(&mut digest)?;
        if hash128(data) != checksum {
            return Err("dispatch snapshot checksum mismatch".into());
        }
        let mut src = &data[MAGIC.len()..];
        let snapshot = Self::get(&mut src)?;
        if !src.is_empty() {
            return Err("trailing dispatch data".into());
        }
        snapshot.validate()?;
        Ok((snapshot, checksum))
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self, String> {
        Self::load_with_checksum(path).map(|(snapshot, _)| snapshot)
    }

    /// Return the verified wire checksum from the same read as the snapshot.
    /// It covers the complete payload, including resource pre- and postimages.
    /// Use a separate cryptographic digest to authenticate trusted files.
    pub fn load_with_checksum(path: impl AsRef<Path>) -> Result<(Self, u128), String> {
        let mut bytes = Vec::new();
        fs::File::open(path.as_ref())
            .and_then(|f| f.take((MAX_FILE + 1) as u64).read_to_end(&mut bytes))
            .map_err(|e| format!("reading {}: {e}", path.as_ref().display()))?;
        Self::decode_with_checksum(&bytes)
    }

    /// Publish a complete, owner-only file without replacing earlier evidence.
    pub fn write_new(&self, path: impl AsRef<Path>) -> Result<(), String> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let path = path.as_ref();
        let parent = path.parent().ok_or("snapshot needs a file name")?;
        let bytes = self.encode()?;
        let tmp = parent.join(format!(
            ".pf-dispatch-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let write = || -> std::io::Result<()> {
            fs::create_dir_all(parent)?;
            let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
            let result = f.write_all(&bytes).and_then(|_| fs::hard_link(&tmp, path));
            let _ = fs::remove_file(&tmp);
            result
        };
        write().map_err(|e| format!("writing {}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_selector_and_explicit_null_descriptions_round_trip() {
        let null = Descriptor::NullBufferSrv([0, 1, 0x1688, 0, 0, 0, 0, 4, 0, 0]);
        let mut bindings = vec![Binding::Embedded];
        bindings.extend((0..65536).map(|index| Binding::Table { index, descriptor: null.clone() }));
        let mut bytes = vec![];
        bindings.put(&mut bytes);
        let mut src = bytes.as_slice();
        assert_eq!(Vec::<Binding>::get(&mut src).unwrap(), bindings);
        assert!(src.is_empty());
        assert!(Vec::<Binding>::get(&mut &bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn wire_rejects_partial_unknown_and_oversized_records() {
        let binding = Binding::Table {
            index: 17,
            descriptor: Descriptor::Buffer {
                resource: 3,
                offset: 16,
                metadata: 64,
                origin: None,
                texture: Some(BufferTexture {
                    resource: 4,
                    view: BufferViewKey {
                        format: 53,
                        offset: 4096,
                        elements: 1,
                        writable: true,
                        swizzle: 0x05040302,
                    },
                }),
            },
        };
        let mut bytes = Vec::new();
        binding.put(&mut bytes);
        assert_eq!(&bytes[..5], &[2, 17, 0, 0, 0]);
        assert_eq!(Binding::get(&mut bytes.as_slice()).unwrap(), binding);
        for n in 0..bytes.len() {
            assert!(Binding::get(&mut &bytes[..n]).is_err());
        }
        bytes[5] = 99;
        assert!(Binding::get(&mut bytes.as_slice()).is_err());
        assert!(Vec::<Binding>::get(&mut &u64::MAX.to_le_bytes()[..]).is_err());
        let mut invalid = MAGIC.to_vec();
        hash128(&invalid).put(&mut invalid);
        assert!(Snapshot::decode(&invalid).unwrap_err().contains("truncated"));
    }
}
