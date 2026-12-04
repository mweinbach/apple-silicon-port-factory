//! A D3D line has a distinct binding contract even when its Metal storage
//! has exactly the same dimensions as a one-row D3D Texture2D.
use super::*;
use dxil_metal::{native::NativeBindings, native_dxil::ResourceKind as Kind};
use objc2_metal::{MTLTexture, MTLTextureType as T};

const SHADER: &[u8] = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/texture1d.dxil");
const MAP: u32 = 0x1688;
const ROW: usize = 128; // words per aligned staging footprint
const WORDS: usize = 8 * 7 * 4;

fn image(format: u32, width: u64, layers: u16, mips: u16, flags: u32) -> Resource {
    allocate(ResourceDesc {
        Dimension: dim::TEXTURE1D,
        Width: width,
        Height: 1,
        DepthOrArraySize: layers,
        MipLevels: mips,
        Format: format,
        SampleCount: 1,
        Flags: flags,
        ..Default::default()
    })
}

fn allocate(d: ResourceDesc) -> Resource {
    Resource::new_committed_default(
        &d,
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "D3D line",
    )
    .unwrap()
}

fn commands(q: &Queue, record: impl FnOnce(&mut CommandList)) {
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    record(&mut list);
    list.close().unwrap();
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
}

fn pixels(r: &Resource, value: impl Fn(u32, u32, u32) -> u32) -> Vec<u32> {
    let mut words = vec![GUARD; ROW * r.desc.subresource_count() as usize];
    for (sub, row) in words.chunks_mut(ROW).enumerate() {
        let mip = sub as u32 % r.desc.mip_levels();
        let layer = sub as u32 / r.desc.mip_levels();
        let width = (r.desc.Width >> mip).max(1) as usize;
        for (x, word) in row[..width].iter_mut().enumerate() {
            *word = value(layer, mip, x as u32);
        }
    }
    words
}

fn transfer(q: &Queue, r: &Resource, words: &[u32], upload: bool) {
    let b = if upload {
        buffer(words)
    } else {
        buffer(&vec![GUARD; words.len()])
    };
    commands(q, |list| {
        for sub in 0..r.desc.subresource_count() {
            let mip = sub % r.desc.mip_levels();
            let fp = PlacedFootprint {
                offset: u64::from(sub) * ROW as u64 * 4,
                format: r.desc.Format,
                width: (r.desc.Width as u32 >> mip).max(1),
                ..footprint(1, 1)
            };
            let tex = CopyLoc::Subresource(r, sub);
            let buf = CopyLoc::Footprint(&b, fp);
            let (dst, src) = if upload { (tex, buf) } else { (buf, tex) };
            list.copy_texture_region(dst, [0; 3], src, None).unwrap();
        }
    });
    if !upload {
        // Queue completion returns the shared staging allocation to the CPU.
        let actual =
            unsafe { std::slice::from_raw_parts(b.cpu_ptr().unwrap().cast::<u32>(), words.len()) };
        for (i, (&got, &want)) in actual.iter().zip(words).enumerate() {
            assert_eq!(got, want, "subresource {}, word {}", i / ROW, i % ROW);
        }
    }
}

fn color(layer: u32, mip: u32, x: u32) -> f32 {
    (128 * layer + 32 * mip + 4 * x + 4) as f32
}

fn expected(i: u32, bound: bool) -> [[u32; 4]; 7] {
    let mut rows = [[0; 4]; 7];
    rows[5][3] = 123;
    if !bound {
        return rows;
    }
    let mip = [0, 1, 2, 3, 256, u32::MAX, 0, 0][i as usize];
    let w = 4u32.checked_shr(mip).unwrap_or(0);
    let aw = if mip < 2 { w } else { 0 };
    let red = |x: f32| [x, 0., 0., 1.].map(f32::to_bits);
    rows[0] = [w, 3, aw, if aw == 0 { 0 } else { 3 }];
    rows[1] = [2, 4, 2, 3];
    rows[2] = red(if i < w { color(0, mip + 1, i) } else { 0. });
    rows[3] = red(if i < 3 { color(1 + i, 0, 0) } else { 0. });
    // Nearest spatial filter, linear mip interpolation and U clamp. The
    // floating slice i - 1.5 rounds to even, then clamps within [1, 4).
    let layer = [1, 1, 1, 3, 3, 3, 3, 3][i as usize];
    let coarse = color(0, 2, (i / 2).min(1));
    rows[4] = [
        (color(0, 1, i.min(3)) + coarse) * 0.5,
        color(layer, 0, i.saturating_sub(1).min(3)),
        coarse,
        color(layer, 1, 1),
    ]
    .map(f32::to_bits);
    rows[5][0] = if i < 4 { (-10i32 - i as i32) as u32 } else { 0 };
    rows[5][1] = if i < 3 { 20 + i } else { 0 };
    rows[5][2] = if w != 0 {
        color(0, mip + 1, 0).to_bits()
    } else {
        0
    };
    rows[6] = red(if i != 0 && i < aw {
        color(1, mip, i)
    } else {
        0.
    });
    rows
}

pub(super) fn run(q: &Queue) {
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![
                range(Class::Srv, 0, 0, 2, 0),
                range(Class::Uav, 0, 0, 2, 2),
            ]),
            Param::DescriptorTable(vec![range(Class::Sampler, 0, 0, 1, 0)]),
            root(RootDescriptorKind::Uav, 2),
        ],
        vec![],
    );
    let p = Arc::new(ComputePipeline::new(rs.clone(), SHADER, "native 1D textures").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let Some(NativeBindings::Dxil(access)) = &p.shader.native_bindings else {
        panic!("missing persisted DXIL bindings")
    };
    assert_eq!(access[0].kind, Kind::Texture1d { component: 9 });
    assert_eq!(access[1].kind, Kind::Texture1dArray { component: 9 });
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 4, true, "lines").unwrap();
    let samplers = DescriptorHeap::new(heap_kind::SAMPLER, 1, true, "line sampler").unwrap();
    let line = image(41, 8, 1, 0, 0);
    let layers = image(41, 4, 5, 3, 0);
    let dst = image(43, 4, 1, 1, resource_flags::ALLOW_UNORDERED_ACCESS);
    let array = image(42, 4, 5, 2, resource_flags::ALLOW_UNORDERED_ACCESS);
    assert_eq!(line.texture().unwrap().textureType(), T::Type2D);
    assert_eq!(array.texture().unwrap().textureType(), T::Type2DArray);
    let wrong = allocate(ResourceDesc {
        Dimension: dim::TEXTURE2D,
        ..line.desc
    });
    assert_eq!(wrong.texture().unwrap().textureType(), T::Type2D);
    for (resource, words) in [
        (&wrong, &[41, 2, MAP, 0, 0, 1][..]), // D3D 2D viewed as 1D
        (&line, &[41, 4, MAP, 0, 0, 1]),      // D3D 1D viewed as 2D
        (&line, &[41, 2, MAP, 0, 4, 1]),      // invalid base
        (&line, &[41, 2, MAP, 0, 1, 4]),      // extends past last mip
        (&layers, &[41, 2, MAP, 0, 0, 1]),    // non-array view
        (&layers, &[41, 3, MAP, 0, 0, 1, 4, 2]),
        (&layers, &[41, 3, MAP, 0, 0, 1, 1, 0]),
    ] {
        assert!(views::srv_entry(Some(resource), Some(&desc(words))).is_err());
    }
    for words in [[42, 3, 2, 0, 1], [42, 3, 0, u32::MAX, 2], [42, 5, 0, 0, 1]] {
        assert!(views::uav_entry(Some(&array), Some(&desc(&words))).is_err());
    }
    for r in [&line, &layers] {
        transfer(q, r, &pixels(r, |l, m, x| color(l, m, x).to_bits()), true);
    }
    for r in [&dst, &array] {
        transfer(q, r, &pixels(r, |_, _, _| GUARD), true);
    }
    let entries = [
        views::srv_entry(Some(&line), Some(&desc(&[41, 2, MAP, 0, 1, u32::MAX]))).unwrap(),
        views::srv_entry(Some(&layers), Some(&desc(&[41, 3, MAP, 0, 0, 2, 1, 3]))).unwrap(),
        views::uav_entry(Some(&dst), None).unwrap(),
        views::uav_entry(Some(&array), Some(&desc(&[42, 3, 1, 1, 3]))).unwrap(),
    ];
    put(
        &samplers,
        0,
        views::sampler_entry(&views::SamplerDesc {
            filter: 1,
            address: [3, 4, 4],
            border: [1.; 4],
            max_lod: 1.,
            ..Default::default()
        })
        .unwrap(),
    );
    let out = buffer(&[GUARD; WORDS + 4]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    for bound in [true, false] {
        write(&out, &[GUARD; WORDS + 4]);
        list.begin(&alloc).unwrap();
        list.set_compute_pipeline(p.clone());
        list.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        list.compute_root.set_table(0, heap.gpu_base).unwrap();
        list.compute_root.set_table(1, samplers.gpu_base).unwrap();
        list.compute_root.set_descriptor(2, out.gpu_va).unwrap();
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
        for (i, slot) in entries.into_iter().enumerate() {
            put(&heap, i, if bound { slot } else { NULL });
        }
        if bound {
            put(&heap, 0, views::srv_entry(Some(&wrong), None).unwrap());
            rejected(q, &list, "incompatible live view");
            put(&heap, 0, entries[1]);
            rejected(q, &list, "incompatible live view");
            let clamped = desc(&[41, 2, MAP, 0, 1, 2, 1f32.to_bits()]);
            put(
                &heap,
                0,
                views::srv_entry(Some(&line), Some(&clamped)).unwrap(),
            );
            rejected(q, &list, "ResourceMinLODClamp");
            put(&heap, 0, entries[0]);
            assert_eq!(read::<4>(&out), [GUARD; 4]);
        }
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        let got = read::<{ WORDS + 4 }>(&out);
        for i in 0..8 {
            for (j, want) in expected(i, bound).iter().enumerate() {
                let n = 4 * (7 * i as usize + j);
                assert_eq!(&got[n..n + 4], want, "bound={bound}, lane {i}, row {j}");
            }
        }
        assert_eq!(got[WORDS..], [GUARD; 4]);
    }
    transfer(
        q,
        &dst,
        &pixels(&dst, |_, _, x| (-10i32 - x as i32) as u32),
        false,
    );
    transfer(
        q,
        &array,
        &pixels(&array, |l, m, x| {
            if m == 1 && x == 1 && (1..=3).contains(&l) {
                19 + l
            } else {
                GUARD
            }
        }),
        false,
    );
}
