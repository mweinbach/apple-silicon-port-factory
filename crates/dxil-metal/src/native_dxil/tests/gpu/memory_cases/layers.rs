//! Single-mip, tightly packed RGBA32 planes in increasing slice or Z order.
use super::*;

pub(super) fn upload(
    g: &Gpu,
    r: &ResourceAccess,
    [w, h, depth]: [u32; 3],
    words: &[u32],
) -> Texture {
    assert!(!r.atomic && !r.comparison && (r.read || r.write));
    assert!(r.class == Class::Uav || (r.class == Class::Srv && !r.write));
    let ty = match r.kind {
        ResourceKind::Texture2dArray { .. } => MTLTextureType::Type2DArray,
        ResourceKind::Texture3d { .. } => MTLTextureType::Type3D,
        _ => unreachable!(),
    };
    let format = match r.kind.texture_component() {
        Some(9) => MTLPixelFormat::RGBA32Float,
        Some(5) => MTLPixelFormat::RGBA32Uint,
        _ => panic!("unsupported case texture {:?}", r.kind),
    };
    let (pixels, tail) = words.as_chunks::<4>();
    let plane = (w as usize).checked_mul(h as usize).unwrap();
    assert!(tail.is_empty() && plane.checked_mul(depth as usize) == Some(pixels.len()));
    let d = MTLTextureDescriptor::new();
    d.setTextureType(ty);
    d.setPixelFormat(format);
    let mut usage = MTLTextureUsage::empty();
    if r.read {
        usage |= MTLTextureUsage::ShaderRead;
    }
    if r.write {
        usage |= MTLTextureUsage::ShaderWrite;
    }
    d.setUsage(usage);
    d.setStorageMode(MTLStorageMode::Shared);
    // sizes() checks positive dimensions. One complete plane per slice.
    unsafe {
        d.setWidth(w as usize);
        d.setHeight(h as usize);
        if ty == MTLTextureType::Type3D {
            d.setDepth(depth as usize);
        } else {
            d.setArrayLength(depth as usize);
        }
    }
    let t = g.device.newTextureWithDescriptor(&d).unwrap();
    for (z, data) in pixels.chunks_exact(plane).enumerate() {
        images::put(&t, z, 0, data);
    }
    t
}

pub(super) fn read(t: &Texture) -> Vec<u32> {
    let count = match t.textureType() {
        MTLTextureType::Type2DArray => t.arrayLength(),
        MTLTextureType::Type3D => t.depth(),
        _ => return read_texture(t),
    };
    (0..count)
        .flat_map(|z| images::get(t, z).into_iter().flatten())
        .collect()
}
