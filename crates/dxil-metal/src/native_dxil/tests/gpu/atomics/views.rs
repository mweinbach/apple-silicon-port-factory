//! A root and a bounded view of the same allocation, and independent
//! array/volume coordinates. Read entire planes to catch incorrect slicing.
use super::super::super::atomics::{alias_root, texture_root, ALIAS, LAYERS};
use super::*;

fn aliased(g: &Gpu, reference: bool) {
    let rs = alias_root();
    let l = rs.layout();
    let opts = CompileOptions::default();
    let t = translate(&CompileRequest::new(ALIAS, Some(&rs), &opts)).unwrap();
    let view = t.access.iter().find(|r| r.atomic).unwrap();
    for k in g.kernels(ALIAS, &rs, reference) {
        let buf = g.buffer(&bytes(&[GUARD; 16 + 4 * 64 + 9]));
        let slot = Slot::buffer(buf.gpuAddress() + 16, 4 * 8);
        view.check_descriptor(&slot).unwrap();
        let table = g.table(&[slot]);
        let mut root = l.new_argument_buffer();
        root.set_root_descriptor(l, 0, buf.gpuAddress());
        root.set_descriptor_table(l, 1, table.gpuAddress());
        g.dispatch(&k, &root.bytes, &[&buf, &table], &[], [4, 1, 1]);
        let data = read(&buf);
        assert_eq!(&data[..4], &[GUARD; 4]);
        assert_eq!(&data[12..16], &[GUARD; 4]);
        assert_eq!(&data[272..], &[GUARD; 9]);
        for group in 0..4 {
            let start = 0xffff_ffe0 + group as u32;
            let total = start.wrapping_add(64);
            assert_eq!(
                &data[4 + 2 * group..6 + 2 * group],
                &[total, total ^ 0xf1234567]
            );
            tickets(data[16 + 64 * group..80 + 64 * group].to_vec(), start);
        }
    }
}

fn image(g: &Gpu, shape: MTLTextureType, usage: MTLTextureUsage) -> Texture {
    let d = MTLTextureDescriptor::new();
    d.setTextureType(shape);
    d.setPixelFormat(MTLPixelFormat::R32Uint);
    d.setUsage(usage);
    d.setStorageMode(MTLStorageMode::Shared);
    // Two by two, three layers or three depth planes. One mip.
    unsafe {
        d.setWidth(2);
        d.setHeight(2);
        if shape == MTLTextureType::Type3D {
            d.setDepth(3);
        } else {
            d.setArrayLength(3);
        }
    }
    g.device.newTextureWithDescriptor(&d).unwrap()
}

fn plane(t: &Texture, z: usize, init: bool) -> [u32; 4] {
    assert_eq!(
        (t.width(), t.height(), t.pixelFormat()),
        (2, 2, MTLPixelFormat::R32Uint)
    );
    let (region, slice) = super::super::images::plane(t, z, 0);
    let mut data = [GUARD; 4];
    let ptr = NonNull::new(data.as_mut_ptr().cast()).unwrap();
    // Exactly four shared R32 texels. Transfers are before encoding or after
    // completion, with the same tightly packed pitch for either texture type.
    unsafe {
        if init {
            t.replaceRegion_mipmapLevel_slice_withBytes_bytesPerRow_bytesPerImage(
                region, 0, slice, ptr, 8, 16,
            );
        } else {
            t.getBytes_bytesPerRow_bytesPerImage_fromRegion_mipmapLevel_slice(
                ptr, 8, 16, region, 0, slice,
            );
        }
    }
    data
}

fn layers(g: &Gpu, reference: bool) {
    let rs = texture_root();
    let l = rs.layout();
    let opts = CompileOptions::default();
    let t = translate(&CompileRequest::new(LAYERS, Some(&rs), &opts)).unwrap();
    let usage =
        MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite | MTLTextureUsage::ShaderAtomic;
    let array = image(g, MTLTextureType::Type2DArray, usage);
    let volume = image(g, MTLTextureType::Type3D, usage);
    let slots = [&array, &volume].map(|tex| Slot::texture(rid(tex.gpuResourceID()), 0., 0));
    let access = |reg| t.access.iter().find(|r| r.register == reg).unwrap();
    access(0)
        .check_atomic_texture(&slots[0], &array, usage)
        .unwrap();
    access(1)
        .check_atomic_texture(&slots[1], &volume, usage)
        .unwrap();
    assert!(access(0)
        .check_atomic_texture(&slots[1], &volume, usage)
        .is_err());
    let table = g.table(&slots);
    for k in g.kernels(LAYERS, &rs, reference) {
        for z in 0..3 {
            plane(&array, z, true);
            plane(&volume, z, true);
        }
        let dst = g.buffer(&bytes(&[GUARD; 768 + 3]));
        let mut root = l.new_argument_buffer();
        root.set_descriptor_table(l, 0, table.gpuAddress());
        root.set_root_descriptor(l, 1, dst.gpuAddress());
        g.dispatch(
            &k,
            &root.bytes,
            &[&table, &dst],
            &[&array, &volume],
            [3, 1, 1],
        );
        let data = read(&dst);
        assert_eq!(&data[768..], &[GUARD; 3]);
        for z in 0..3 {
            let a = plane(&array, z, false);
            let winner = a[1];
            assert!(winner < 64);
            assert_eq!(a, [GUARD, winner, GUARD, GUARD]);
            let start = 0xffff_ffe0 + z as u32;
            let total = start.wrapping_add(64);
            assert_eq!(plane(&volume, 2 - z, false), [GUARD, GUARD, total, GUARD]);
            let lanes = data[z * 256..z * 256 + 256].chunks_exact(4);
            tickets(lanes.clone().map(|v| v[1]).collect(), start);
            for (lane, v) in lanes.enumerate() {
                assert_eq!(v[0], if lane as u32 == winner { NONE } else { winner });
                assert_eq!(&v[2..], &[winner, total]);
            }
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4 with texture atomics"]
fn dispatch_atomic_views_native() {
    let g = Gpu::new();
    aliased(&g, false);
    layers(&g, false);
}

#[test]
#[ignore = "requires physical Metal 4 with texture atomics and the reference converter"]
fn dispatch_atomic_views_reference() {
    let g = Gpu::new();
    aliased(&g, true);
    layers(&g, true);
}
