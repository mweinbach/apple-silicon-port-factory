//! Resource edge cases use CPU expectations derived from the D3D views.
use super::*;
use dxil_metal::runtime::{buffer_metadata_sw, SwTypedFormat, DEFAULT_SWIZZLE};

fn texture_buffer(b: &Buffer, format: MTLPixelFormat, width: usize, bytes: usize, write: bool) -> Texture {
    let d = MTLTextureDescriptor::new();
    d.setTextureType(MTLTextureType::TypeTextureBuffer);
    d.setPixelFormat(format);
    unsafe {
        d.setWidth(width);
    }
    d.setStorageMode(MTLStorageMode::Shared);
    d.setUsage(if write {
        MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite
    } else {
        MTLTextureUsage::ShaderRead
    });
    b.newTextureWithDescriptor_offset_bytesPerRow(&d, 0, width * bytes).unwrap()
}

fn hardware(b: &Buffer, view: &Texture, bytes: u64) -> Entry {
    Entry::buffer_view(&BufferView {
        gpu_va: b.gpuAddress(),
        size: bytes,
        texture_buffer_view_id: id(view.gpuResourceID()),
        texture_view_offset_in_elements: 0,
        typed_buffer: true,
    })
}

// Copy a typed SRV to a typed UAV, read the UAV back in the same invocation,
// and save both register images via a raw buffer. Four threads deliberately
// access views of different lengths.
#[rustfmt::skip]
fn copy_views()->Vec<u8>{
    let mut b=vec![];
    inst(&mut b,0x406a,&[]);
    inst(&mut b,0x858,&[0x107000,0,0x4444]);
    inst(&mut b,0x89c,&[0x11e000,0,0x4444]);
    inst(&mut b,157,&[0x11e000,1]);
    inst(&mut b,95,&[0x20012]);
    inst(&mut b,104,&[3]);
    inst(&mut b,155,&[4,1,1]);
    inst(&mut b,45,&[0x1000f2,0,0x20006,0x107e46,0]);
    inst(&mut b,164,&[0x11e0f2,0,0x20006,0x100e46,0]);
    inst(&mut b,163,&[0x1000f2,1,0x20006,0x11ee46,0]);
    inst(&mut b,41,&[0x100012,2,0x2000a,0x4001,5]);
    inst(&mut b,166,&[0x11e0f2,1,0x10000a,2,0x100e46,0]);
    inst(&mut b,30,&[0x100012,2,0x10000a,2,0x4001,16]);
    inst(&mut b,166,&[0x11e0f2,1,0x10000a,2,0x100e46,1]);
    inst(&mut b,62,&[]);
    shader(0x50050,&[],&[],&b)
}

#[test]
fn linear_native_software_and_null_views() {
    let Some(g) = Gpu::new() else { return };
    let t = run(&copy_views(), None).unwrap();
    assert!(t.bindings.iter().any(|b| b.class == Class::Uav && b.register == 0 && b.read && b.write));
    let f = g.native(&t);
    for mode in ["native", "software", "null"] {
        let src = g.buffer(&[13, 29, 47, 99]);
        let dst = g.buffer(&[0xcd; 64]);
        let input = texture_buffer(&src, MTLPixelFormat::R8Uint, 2, 1, false);
        let output = texture_buffer(&dst, MTLPixelFormat::RGBA32Uint, 3, 16, true);
        let trace = g.buffer(&[0xcd; 144]);
        let (srv, uav) = match mode {
            "native" => (hardware(&src, &input, 2), hardware(&dst, &output, 48)),
            "software" => (
                // Deliberately unaligned R8, mapped to (R,1,0,A).
                Entry::buffer(
                    src.gpuAddress() + 1,
                    buffer_metadata_sw(2, SwTypedFormat::R8Uint, (5 << 3) | (4 << 6) | (3 << 9)),
                ),
                Entry::buffer(
                    dst.gpuAddress(),
                    buffer_metadata_sw(12, SwTypedFormat::R10G10B10A2Uint, DEFAULT_SWIZZLE),
                ),
            ),
            _ => (Entry::NULL, Entry::NULL),
        };
        let mut entries = vec![Entry::NULL; t.bindings.len()];
        for b in &t.bindings {
            let Location::Linear { offset } = b.location else { panic!() };
            entries[offset as usize / runtime::DESCRIPTOR_TABLE_ENTRY_SIZE] = match (b.class, b.register) {
                (Class::Srv, 0) => srv,
                (Class::Uav, 0) => uav,
                (Class::Uav, 1) => Entry::buffer(trace.gpuAddress(), 128),
                _ => panic!(),
            };
        }
        let root = g.table(&entries);
        g.dispatch(
            &f,
            size(4, 1),
            &root,
            &[
                Obj::from_ref(&*src),
                Obj::from_ref(&*dst),
                Obj::from_ref(&*trace),
                Obj::from_ref(&*input),
                Obj::from_ref(&*output),
            ],
        );
        let got = read_words(&trace);
        for i in 0..4 {
            let v = match mode {
                "native" => [[13, 29, 0, 0][i], 0, 0, 1],
                "software" => [[29, 47, 0, 0][i], 1, 0, 1],
                _ => [0; 4],
            };
            assert_eq!(got[i * 8..i * 8 + 4], v, "{mode} SRV {i}");
            assert_eq!(got[i * 8 + 4..i * 8 + 8], if i < 3 { v } else { [0; 4] }, "{mode} UAV {i}");
        }
        assert_eq!(got[32..], [0xcdcdcdcd; 4]);
        let dst = read_words(&dst);
        let end = match mode {
            "native" => 12,
            "software" => {
                assert_eq!(dst[..3], [0x4000041d, 0x4000042f, 0x40000400]);
                3
            }
            _ => 0,
        };
        assert!(dst[end..].iter().all(|&x| x == 0xcdcdcdcd));
    }
}

// Read one mip per thread, pass it through a read_write 2D UAV and record
// the result. This also checks out-of-range missing component defaults.
#[rustfmt::skip]
fn load_mips()->Vec<u8>{
    let mut b=vec![];
    inst(&mut b,0x406a,&[]);
    inst(&mut b,0x1858,&[0x107000,0,0x4444]);
    inst(&mut b,0x189c,&[0x11e000,0,0x4444]);
    inst(&mut b,157,&[0x11e000,1]);
    inst(&mut b,95,&[0x20012]);
    inst(&mut b,104,&[2]);
    inst(&mut b,155,&[4,1,1]);
    inst(&mut b,54,&[0x1000f2,0,0x4001,0]);
    inst(&mut b,54,&[0x100082,0,0x2000a]);
    inst(&mut b,45,&[0x1000f2,1,0x100e46,0,0x107e46,0]);
    inst(&mut b,54,&[0x100012,0,0x2000a]);
    inst(&mut b,164,&[0x11e0f2,0,0x100e46,0,0x100e46,1]);
    inst(&mut b,163,&[0x1000f2,1,0x100e46,0,0x11ee46,0]);
    inst(&mut b,41,&[0x100012,0,0x2000a,0x4001,4]);
    inst(&mut b,166,&[0x11e0f2,1,0x10000a,0,0x100e46,1]);
    inst(&mut b,62,&[]);
    shader(0x50050,&[],&[],&b)
}

#[test]
fn mip_clamp_and_read_after_texture_store() {
    let Some(g) = Gpu::new() else { return };
    let rs = compute_root();
    let t = run(&load_mips(), Some(&rs)).unwrap();
    let f = g.native(&t);
    let make = |format, mips, usage| {
        let d = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(format, 4, 4, mips)
        };
        d.setStorageMode(MTLStorageMode::Shared);
        d.setUsage(usage);
        g.dev.newTextureWithDescriptor(&d).unwrap()
    };
    let input = make(MTLPixelFormat::RG32Uint, true, MTLTextureUsage::ShaderRead);
    for level in 0..3 {
        let texel = [10u32 + level as u32, 20];
        unsafe {
            input.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(1, 1),
                level,
                NonNull::new(texel.as_ptr() as *mut c_void).unwrap(),
                8,
            );
        }
    }
    let output = make(MTLPixelFormat::RGBA32Uint, false, MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
    for clamp in [0.0f32, 1.25, 2.25] {
        let trace = g.buffer(&[0xcd; 64]);
        let mut entries = [Entry::NULL; 150];
        entries[14] = Entry::texture(id(input.gpuResourceID()), clamp, 0);
        entries[142] = Entry::texture(id(output.gpuResourceID()), 0., 0);
        entries[143] = Entry::buffer(trace.gpuAddress(), 64);
        let table = g.table(&entries);
        let mut root = rs.layout().new_argument_buffer();
        root.set_descriptor_table(rs.layout(), 0, table.gpuAddress());
        let root = g.buffer(&root.bytes);
        g.dispatch(
            &f,
            size(4, 1),
            &root,
            &[Obj::from_ref(&*table), Obj::from_ref(&*trace), Obj::from_ref(&*input), Obj::from_ref(&*output)],
        );
        let got = read_words(&trace);
        for i in 0..4 {
            let want = if i < 3 && clamp <= 2.0 && clamp.floor() <= i as f32 {
                [10 + i as u32, 20, 0, 1]
            } else {
                [0, 0, 0, 1]
            };
            assert_eq!(got[4 * i..4 * i + 4], want, "clamp {clamp}, mip {i}");
        }
    }
}

#[test]
fn explicit_level_applies_sampler_bias_before_the_view_clamp() {
    let Some(g) = Gpu::new() else { return };
    let mut b = vec![];
    inst(&mut b, 0x406a, &[]);
    inst(&mut b, 90, &[0x106000, 0]);
    inst(&mut b, 0x1858, &[0x107000, 0, 0x5555]);
    inst(&mut b, 157, &[0x11e000, 0]);
    inst(&mut b, 104, &[1]);
    inst(&mut b, 155, &[1, 1, 1]);
    // sample_l r0, (0,0), t0, s0, 1
    inst(&mut b, 72, &[0x1000f2, 0, 0x4002, 0, 0, 0, 0, 0x107e46, 0, 0x106000, 0, 0x4001, 0x3f800000]);
    inst(&mut b, 166, &[0x11e0f2, 0, 0x4001, 0, 0x100e46, 0]);
    inst(&mut b, 62, &[]);
    let rs = compute_root();
    let f = g.native(&run(&shader(0x50050, &[], &[], &b), Some(&rs)).unwrap());
    let d = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::RGBA32Float,
            4,
            4,
            true,
        )
    };
    d.setStorageMode(MTLStorageMode::Shared);
    d.setUsage(MTLTextureUsage::ShaderRead);
    let t = g.dev.newTextureWithDescriptor(&d).unwrap();
    for mip in 0..3 {
        let data = rgba(&[layer_color(mip)]);
        unsafe {
            t.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(1, 1),
                mip,
                NonNull::new(data.as_ptr() as *mut c_void).unwrap(),
                16,
            );
        }
    }
    let d = MTLSamplerDescriptor::new();
    d.setMipFilter(MTLSamplerMipFilter::Nearest);
    d.setSupportArgumentBuffers(true);
    let s = g.dev.newSamplerStateWithDescriptor(&d).unwrap();
    for (bias, min_lod, mip) in [(-1., 0., 0), (0., 0., 1), (1., 0., 2), (-1., 2., 2)] {
        let out = g.buffer(&[0xcd; 16]);
        let mut entries = [Entry::NULL; 150];
        entries[14] = Entry::texture(id(t.gpuResourceID()), min_lod, 0);
        entries[142] = Entry::buffer(out.gpuAddress(), 16);
        let table = g.table(&entries);
        let samplers = g.table(&[Entry::sampler(id(s.gpuResourceID()), bias)]);
        let mut root = rs.layout().new_argument_buffer();
        root.set_descriptor_table(rs.layout(), 0, table.gpuAddress());
        root.set_descriptor_table(rs.layout(), 1, samplers.gpuAddress());
        g.dispatch(
            &f,
            size(1, 1),
            &g.buffer(&root.bytes),
            &[Obj::from_ref(&*table), Obj::from_ref(&*samplers), Obj::from_ref(&*t), Obj::from_ref(&*out)],
        );
        assert_eq!(read_words(&out), layer_color(mip).map(f32::to_bits), "bias {bias}, min_lod {min_lod}");
    }
}
