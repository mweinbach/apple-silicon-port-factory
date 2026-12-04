//! Compare original DXC inputs with independent word-for-word CPU results.
//! Also exercise the pre-existing converter on fully populated views.
use super::super::selections::*;
use super::*;

const GUARD: u32 = 0xcdcdcdcd;
const LANES: usize = 64;

fn rewrite(heap: &Buffer, slots: &[Slot]) {
    let data: Vec<_> = slots.iter().flat_map(Slot::to_bytes).collect();
    assert_eq!(heap.length(), data.len());
    // Storage is shared and CPU-owned until the first queue commit.
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), heap.contents().cast().as_ptr(), data.len());
    }
}

mod capture;
mod sampling;

fn check_slots(r: &ResourceAccess, slots: &[Slot]) {
    for i in r.descriptor_range(slots.len() as u32).unwrap() {
        r.check_descriptor(&slots[i as usize]).unwrap();
    }
}

fn tables(g: &Gpu, reference: bool) {
    let data: Vec<u32> = (0..96)
        .map(|i| (i as u32 * 0x1a205d) ^ 0xac83715b)
        .collect();
    let src = g.buffer(&bytes(&data));
    let salts = [0x8123abcd, 0x35461278];
    let cb = salts.map(|x| g.buffer(&bytes(&[x; 64])));
    for (dxil, tail) in TABLES.into_iter().zip([9, u32::MAX]) {
        let rs = tables_root(tail);
        let l = rs.layout();
        let t = translate(&CompileRequest::new(
            dxil,
            Some(&rs),
            &CompileOptions::default(),
        ))
        .unwrap();
        for k in g.kernels(dxil, &rs, reference) {
            // Native also exercises defined null, out-of-view read and dropped
            // store behavior. All physical allocations have sentinel padding.
            for short in [false, true] {
                if short && k.reference {
                    continue;
                }
                let out = [(); 3].map(|_| g.buffer(&bytes(&[GUARD; LANES * 4 + 8])));
                let mut slots = [Slot::NULL; 23];
                let view = &mut slots[2..];
                let raw = |i: usize| (4 + 5 * i, if short { [1, 0, 4, 3][i] } else { 4 });
                let extra = |i: usize| (32 + 6 * i, if short { i % 3 } else { 2 });
                let rows = |i: usize| if short { [LANES, 0, 30][i] } else { LANES };
                for i in 0..4 {
                    let (base, n) = raw(i);
                    if n > 0 {
                        view[3 + i] =
                            Slot::buffer(src.gpuAddress() + base as u64 * 4, n as u64 * 4);
                    }
                }
                for i in 0..7 {
                    let (base, n) = extra(i);
                    if n > 0 {
                        view[14 + i] =
                            Slot::buffer(src.gpuAddress() + base as u64 * 4, n as u64 * 8);
                    }
                }
                for i in 0..3 {
                    if rows(i) > 0 {
                        view[7 + i] = Slot::buffer(out[i].gpuAddress() + 16, rows(i) as u64 * 16);
                    }
                }
                for i in 0..2 {
                    view[10 + i] = Slot::buffer(cb[i].gpuAddress(), 256);
                }
                for r in &t.access {
                    check_slots(r, view);
                }
                // A subtable inside a larger heap. The command has already
                // been encoded when the volatile descriptors are replaced.
                let mut initial = slots;
                initial[5..9].rotate_left(1);
                initial[12..14].reverse();
                let heap = g.table(&initial);
                let mut root = l.new_argument_buffer();
                root.set_descriptor_table(l, 1, heap.gpuAddress() + 48);
                g.dispatch_bound(
                    &k,
                    &root.bytes,
                    (
                        &[&src, &cb[0], &cb[1], &heap, &out[0], &out[1], &out[2]],
                        &[],
                    ),
                    [2, 1, 1],
                    [None; 2],
                    || rewrite(&heap, &slots),
                );
                assert_eq!(read(&src), data);
                let mut expected = [[GUARD; LANES * 4 + 8]; 3];
                for id in 0..LANES {
                    let dst = id % 3;
                    if id >= rows(dst) {
                        continue;
                    }
                    let (a, n) = raw((id ^ (id >> 2)) & 3);
                    let (b, m) = extra((id * 5 + 1) % 7);
                    let x = if id & 3 < n { data[a + (id & 3)] } else { 0 };
                    let y = data[raw(2).0] ^ salts[id / 32];
                    let j = b + (id & 1) * 2;
                    let z = if id & 1 < m { data[j] ^ data[j + 1] } else { 0 };
                    let start = 4 + id * 4;
                    expected[dst][start..start + 4].copy_from_slice(&[
                        x,
                        y,
                        z,
                        ((m << 16) | n * 4) as u32,
                    ]);
                }
                for i in 0..3 {
                    assert_eq!(
                        read(&out[i]),
                        expected[i],
                        "table tail {tail}, output {i}, short={short}, reference={}",
                        k.reference
                    );
                }
            }
        }
    }
}

fn pixel(texture: usize, x: usize) -> [u32; 4] {
    [0, 1, 2, 3].map(|c| ((100 * texture + 10 * x + c) as f32 + 0.25).to_bits())
}

fn colors(g: &Gpu, i: usize) -> Texture {
    let t = g.texture(
        MTLPixelFormat::RGBA32Float,
        4,
        1,
        MTLTextureUsage::ShaderRead,
    );
    upload(&t, &(0..4).flat_map(|x| pixel(i, x)).collect::<Vec<_>>());
    t
}

fn states(g: &Gpu) -> [Retained<Obj<dyn MTLSamplerState>>; 2] {
    [
        MTLSamplerAddressMode::Repeat,
        MTLSamplerAddressMode::ClampToEdge,
    ]
    .map(|mode| {
        let desc = MTLSamplerDescriptor::new();
        desc.setSAddressMode(mode);
        desc.setSupportArgumentBuffers(true);
        g.device.newSamplerStateWithDescriptor(&desc).unwrap()
    })
}

fn direct(g: &Gpu, reference: bool) {
    let rs = direct_root();
    let t = translate(&CompileRequest::new(
        DIRECT,
        Some(&rs),
        &CompileOptions::default(),
    ))
    .unwrap();
    dispatch_direct(g, &t.access, g.kernels(DIRECT, &rs, reference));
}

fn dispatch_direct(g: &Gpu, access: &[ResourceAccess], kernels: impl IntoIterator<Item = Kernel>) {
    let tex = [0, 1, 2].map(|i| colors(g, i));
    let samplers = states(g);
    let salt = 0x6543ba98;
    let cb = g.buffer(&bytes(&[salt; 64]));
    for k in kernels {
        for null in [false, true] {
            if null && k.reference {
                continue;
            }
            let out = [(); 2].map(|_| g.buffer(&bytes(&[GUARD; LANES * 4 + 4])));
            let mut resources = [Slot::NULL; 9];
            resources[1] = Slot::buffer(cb.gpuAddress(), 256);
            for i in 0..3 {
                if !null || i != 1 {
                    resources[3 + i] = Slot::texture(rid(tex[i].gpuResourceID()), 0., 0);
                }
            }
            let mut sampler = [Slot::NULL; 4];
            for i in 0..2 {
                resources[7 + i] = Slot::buffer(out[i].gpuAddress(), LANES as u64 * 16);
                sampler[2 + i] = Slot::sampler(rid(samplers[i].gpuResourceID()), 0.);
            }
            for r in access {
                check_slots(
                    r,
                    if r.class == Class::Sampler {
                        &sampler
                    } else {
                        &resources
                    },
                );
            }
            let mut initial = resources;
            initial[3..6].rotate_left(1);
            let heap = g.table(&initial);
            let mut before = sampler;
            before.swap(2, 3);
            let smp = g.table(&before);
            g.dispatch_bound(
                &k,
                &[0; 8],
                (&[&cb, &out[0], &out[1]], &[&tex[0], &tex[1], &tex[2]]),
                [2, 1, 1],
                [Some(&heap), Some(&smp)],
                || {
                    rewrite(&heap, &resources);
                    rewrite(&smp, &sampler);
                },
            );
            let mut expected = [[GUARD; LANES * 4 + 4]; 2];
            for id in 0..LANES {
                let tex = (id >> 1) % 3;
                let color = if null && tex == 1 {
                    [0; 4]
                } else {
                    pixel(tex, [1, 3][id & 1])
                };
                expected[id & 1][4 * id..4 * id + 4].copy_from_slice(&color.map(|x| x ^ salt));
            }
            for i in 0..2 {
                assert_eq!(
                    read(&out[i]),
                    expected[i],
                    "direct {i}, null={null}, reference={}",
                    k.reference
                );
            }
        }
    }
}

fn cached_access(shader: &crate::CompiledShader) -> &[ResourceAccess] {
    let Some(crate::native::NativeBindings::Dxil(access)) = &shader.native_bindings else {
        panic!("missing cached descriptor requirements");
    };
    access
}

#[test]
#[ignore = "requires a physical Metal 4 device and Xcode Metal tools"]
fn dispatch_descriptor_cache_only() {
    let g = Gpu::new();
    replay_cache(&[(DIRECT, direct_root())], |shader| {
        dispatch_direct(&g, cached_access(shader), [g.metallib(shader)]);
    });
    let rs = depth_root();
    replay_cache(&[(DEPTH_HEAP, rs.clone())], |shader| {
        sampling::dispatch_depth(&g, &rs, cached_access(shader), [g.metallib(shader)]);
    });
}

fn interlocked(g: &Gpu, reference: bool) {
    let rs = direct_root();
    let t = translate(&CompileRequest::new(
        TICKETS,
        Some(&rs),
        &CompileOptions::default(),
    ))
    .unwrap();
    let counter = t.access.iter().find(|r| r.atomic).unwrap();
    let dst = t.access.iter().find(|r| !r.atomic).unwrap();
    let rw = MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite;
    let usage = rw | MTLTextureUsage::ShaderAtomic;
    let starts = [0xffff_fff4u32, 123, 0x8000_0001];
    let images = starts.map(|_| g.texture(MTLPixelFormat::R32Uint, 3, 1, usage));
    // Two slots select the same image. The first counter wraps with
    // contention across lanes and groups. No ticket order is guaranteed.
    let target = [0, 1, 0, 2];
    for k in g.kernels(TICKETS, &rs, reference) {
        let out = g.buffer(&bytes(&[GUARD; LANES + 2]));
        let mut slots = [Slot::NULL; 6];
        slots[0] = Slot::buffer(out.gpuAddress(), LANES as u64 * 4);
        check_slots(dst, &slots);
        for (i, image) in images.iter().enumerate() {
            upload(image, &[GUARD, starts[i], GUARD]);
        }
        for index in counter.descriptor_range(slots.len() as u32).unwrap() {
            let image = &images[target[index as usize - 2]];
            let slot = Slot::texture(rid(image.gpuResourceID()), 0., 0);
            assert!(counter.check_descriptor(&slot).is_err());
            assert!(counter.check_atomic_texture(&slot, image, rw).is_err());
            counter.check_atomic_texture(&slot, image, usage).unwrap();
            slots[index as usize] = slot;
        }
        let mut initial = slots;
        initial[2..].rotate_left(1);
        let heap = g.table(&initial);
        g.dispatch_bound(
            &k,
            &[0; 8],
            (&[&out], &[&images[0], &images[1], &images[2]]),
            [2, 1, 1],
            [Some(&heap), None],
            || rewrite(&heap, &slots),
        );
        let words = read(&out);
        assert_eq!(&words[LANES..], &[GUARD; 2]);
        for (i, image) in images.iter().enumerate() {
            let mut tickets = (0..LANES)
                .filter(|lane| target[lane & 3] == i)
                .map(|lane| words[lane].wrapping_sub(starts[i]))
                .collect::<Vec<_>>();
            tickets.sort_unstable();
            let count = tickets.len() as u32;
            assert_eq!(tickets, (0..count).collect::<Vec<_>>());
            assert_eq!(
                read_texture(image),
                [GUARD, starts[i].wrapping_add(count), GUARD]
            );
        }
    }
}

fn alias(g: &Gpu, reference: bool) {
    let rs = alias_root(u32::MAX);
    let l = rs.layout();
    let tex = [colors(g, 0), colors(g, 1)];
    let states = states(g);
    let samplers = g.table(&[
        Slot::NULL,
        Slot::sampler(rid(states[0].gpuResourceID()), 0.),
        Slot::sampler(rid(states[1].gpuResourceID()), 0.),
    ]);
    for k in g.kernels(ALIAS, &rs, reference) {
        let echo = g.buffer(&bytes(&[GUARD; LANES * 4 + 4]));
        let target = g.texture(
            MTLPixelFormat::RGBA32Uint,
            LANES + 1,
            1,
            MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite,
        );
        let mut expected = [GUARD; LANES * 4 + 4];
        upload(&target, &expected);
        // Every lane owns one texel. Different indices in the unbounded
        // range may select the very same UAV within a single invocation.
        let dst = Slot::texture(rid(target.gpuResourceID()), 0., 0);
        let heap = g.table(&[
            Slot::texture(rid(tex[0].gpuResourceID()), 0., 0),
            Slot::texture(rid(tex[1].gpuResourceID()), 0., 0),
            Slot::buffer(echo.gpuAddress(), LANES as u64 * 16),
            Slot::NULL,
            dst,
            dst,
        ]);
        let mut root = l.new_argument_buffer();
        root.set_constants(l, 0, 0, &[1]);
        root.set_descriptor_table(l, 1, heap.gpuAddress());
        root.set_descriptor_table(l, 2, samplers.gpuAddress());
        g.dispatch(
            &k,
            &root.bytes,
            &[&echo, &heap, &samplers],
            &[&tex[0], &tex[1], &target],
            [2, 1, 1],
        );
        for id in 0..LANES {
            expected[id * 4..id * 4 + 4].copy_from_slice(&pixel(id & 1, [1, 3][(id >> 1) & 1]));
        }
        assert_eq!(
            read_texture(&target),
            expected,
            "UAV store, reference={}",
            k.reference
        );
        assert_eq!(
            read(&echo),
            expected,
            "read through alias, reference={}",
            k.reference
        );
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device with texture atomics"]
fn dispatch_descriptor_selections() {
    let g = Gpu::new();
    tables(&g, false);
    direct(&g, false);
    interlocked(&g, false);
    sampling::depth(&g, false);
    alias(&g, false);
}

#[test]
#[ignore = "requires physical Metal 4 with texture atomics and the compatibility converter"]
fn compare_descriptor_selections() {
    let g = Gpu::new();
    tables(&g, true);
    direct(&g, true);
    interlocked(&g, true);
    sampling::depth(&g, true);
    alias(&g, true);
}

/// One heap supplies both the table and absolute SM 6.6 selections. Two
/// independently indexed UAVs alias the same view. Check both storage paths.
#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_descriptor_edge() {
    use crate::runtime::{buffer_metadata_sw, BufferView, SwTypedFormat, DEFAULT_SWIZZLE};
    let g = Gpu::new();
    let rs = edge_root(2);
    let l = rs.layout();
    let t = translate(&CompileRequest::new(
        EDGE,
        Some(&rs),
        &CompileOptions::default(),
    ))
    .unwrap();
    let first = g.buffer(&bytes(&[37, 83]));
    let last = g.buffer(&bytes(&[91, 127]));
    for k in g.kernels(EDGE, &rs, false) {
        for software in [false, true] {
            let out = g.buffer(&bytes(&[GUARD; LANES * 4 + 4]));
            let data = g.buffer(&bytes(&[GUARD; (LANES + 3) * 4]));
            let d = MTLTextureDescriptor::new();
            d.setTextureType(MTLTextureType::TypeTextureBuffer);
            d.setPixelFormat(MTLPixelFormat::RGBA32Uint);
            unsafe {
                d.setWidth(LANES + 2);
            }
            d.setStorageMode(MTLStorageMode::Shared);
            d.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
            let texture = data
                .newTextureWithDescriptor_offset_bytesPerRow(&d, 0, (LANES + 2) * 16)
                .unwrap();
            let hardware = Slot::buffer_view(&BufferView {
                gpu_va: data.gpuAddress() + 32,
                size: LANES as u64 * 16,
                texture_buffer_view_id: rid(texture.gpuResourceID()),
                texture_view_offset_in_elements: 2,
                typed_buffer: true,
            });
            let raw = Slot::buffer(
                data.gpuAddress() + 32,
                buffer_metadata_sw(
                    (LANES + 1) as u64 * 16,
                    SwTypedFormat::R32G32B32A32Uint,
                    DEFAULT_SWIZZLE,
                ),
            );
            let (before, after) = if software {
                (hardware, raw)
            } else {
                (raw, hardware)
            };
            let mut slots = [
                Slot::NULL,
                Slot::buffer(first.gpuAddress(), 8),
                Slot::buffer(last.gpuAddress(), 8),
                Slot::buffer(out.gpuAddress(), LANES as u64 * 16),
                Slot::NULL,
                before,
                before,
            ];
            let heap = g.table(&slots);
            slots[5..].fill(after);
            for r in &t.access {
                check_slots(r, &slots);
            }
            let mut root = l.new_argument_buffer();
            root.set_descriptor_table(l, 0, heap.gpuAddress());
            g.dispatch_bound(
                &k,
                &root.bytes,
                (&[&first, &last, &out, &data], &[&texture]),
                [2, 1, 1],
                [Some(&heap), None],
                || rewrite(&heap, &slots),
            );
            let width = LANES as u32 + u32::from(software);
            let mut expected = vec![GUARD; LANES * 4 + 4];
            for id in 0..LANES {
                expected[4 * id..4 * id + 4].copy_from_slice(&[
                    [37, 91][id & 1],
                    127,
                    width,
                    id as u32,
                ]);
            }
            assert_eq!(
                read(&out),
                expected,
                "read through alias, software={software}"
            );
            expected.splice(0..0, [GUARD; 8]);
            assert_eq!(
                read(&data),
                expected,
                "prefixed view and guards, software={software}"
            );
        }
    }
}
