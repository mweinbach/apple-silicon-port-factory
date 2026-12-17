//! Dispatch unmodified DXC fixtures. Check every lane and the output guard.
use super::super::{
    gather::{signature, COLOR, INTEGER, RUN},
    selections::replay_cache,
};
use super::*;
use objc2_foundation::NSRange;
use oracle::Probe;
use MTLSamplerAddressMode as Mode;

mod oracle;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Case {
    Color,
    Run,
    // Single-channel 2D with default alpha, independently swizzled array.
    Views,
    Integer,
    Unorm,
}

impl Case {
    fn fixture(self) -> &'static [u8] {
        match self {
            Self::Color | Self::Views | Self::Unorm => COLOR,
            Self::Integer => INTEGER,
            Self::Run => RUN,
        }
    }

    fn pixel(self, array: bool, z: usize, x: usize, y: usize) -> [u32; 4] {
        let n = (z * 262144 + y * 32768 + x) as u32;
        match self {
            // Use normalized endpoints so every expected bit is specified.
            Self::Unorm => [1, 2, 4, 8].map(|bit| {
                let set = (x + 7 * y + 5 * z) & bit != 0;
                (u32::from(set) as f32).to_bits()
            }),
            Self::Integer => [0x8000_0000 | n, 0, 0, 0xf800_0000 | n],
            Self::Views if !array => {
                let red = match x + y * 7 {
                    0 => (-0.0f32).to_bits(),
                    1 => 1, // smallest positive float subnormal
                    2 => f32::INFINITY.to_bits(),
                    3 => f32::NEG_INFINITY.to_bits(),
                    4 => f32::NAN.to_bits(),
                    _ => (n as f32 + 2.).to_bits(),
                };
                [red, 0, 0, 1f32.to_bits()]
            }
            _ => [2, 3, 4, 5].map(|c| ((n * 4 + c) as f32).to_bits()),
        }
    }

    fn image(self, g: &Gpu, [w, h]: [usize; 2], array: bool) -> (Texture, Texture) {
        let single = self == Self::Views && !array;
        let format = match self {
            Self::Unorm => MTLPixelFormat::RGBA8Unorm,
            Self::Integer if array => MTLPixelFormat::RGBA32Uint,
            Self::Integer => MTLPixelFormat::RGBA32Sint,
            _ if single => MTLPixelFormat::R32Float,
            _ => MTLPixelFormat::RGBA32Float,
        };
        let ty = if array {
            MTLTextureType::Type2DArray
        } else {
            MTLTextureType::Type2D
        };
        // Expose a nonzero base mip and slice. Keep a second visible mip
        // filled with poison so a sampler LOD clamp cannot go unnoticed.
        let base = usize::from(w.max(h) <= 8192);
        let first = usize::from(array);
        let count = if array { 3 } else { 1 };
        let levels = if w.max(h) > 1 { 2 } else { 1 };
        let d = MTLTextureDescriptor::new();
        d.setPixelFormat(format);
        d.setTextureType(ty);
        d.setStorageMode(MTLStorageMode::Shared);
        d.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::PixelFormatView);
        unsafe {
            d.setWidth(w << base);
            d.setHeight(h << base);
            d.setArrayLength(first + count);
            d.setMipmapLevelCount(base + levels);
        }
        let t = g.device.newTextureWithDescriptor(&d).unwrap();
        let words = if single || self == Self::Unorm { 1 } else { 4 };
        for z in 0..first + count {
            for mip in 0..base + levels {
                let (mw, mh) = ((t.width() >> mip).max(1), (t.height() >> mip).max(1));
                let mut data = vec![0xcccccccc; mw * mh * words];
                if mip == base && z >= first {
                    for (i, dst) in data.chunks_exact_mut(words).enumerate() {
                        let pixel = self.pixel(array, z - first, i % mw, i / mw);
                        if self == Self::Unorm {
                            dst[0] =
                                u32::from_le_bytes(pixel.map(|v| if v == 0 { 0 } else { 255 }));
                        } else {
                            dst.copy_from_slice(&pixel[..words]);
                        }
                    }
                }
                // One complete, tightly packed plane of shared storage.
                unsafe {
                    t.replaceRegion_mipmapLevel_slice_withBytes_bytesPerRow_bytesPerImage(
                        region(mw, mh),
                        mip,
                        z,
                        NonNull::new(data.as_mut_ptr().cast()).unwrap(),
                        mw * words * 4,
                        data.len() * 4,
                    );
                }
            }
        }
        let mip = NSRange::new(base, levels);
        let slices = NSRange::new(first, count);
        let view = unsafe {
            if self == Self::Views && array {
                t.newTextureViewWithPixelFormat_textureType_levels_slices_swizzle(
                    format,
                    ty,
                    mip,
                    slices,
                    MTLTextureSwizzleChannels {
                        red: MTLTextureSwizzle::Blue,
                        green: MTLTextureSwizzle::Red,
                        blue: MTLTextureSwizzle::Alpha,
                        alpha: MTLTextureSwizzle::Green,
                    },
                )
            } else {
                t.newTextureViewWithPixelFormat_textureType_levels_slices(format, ty, mip, slices)
            }
        }
        .unwrap();
        (t, view)
    }
}

#[derive(Clone, Copy, Debug)]
struct State {
    mode: [Mode; 2],
    border: MTLSamplerBorderColor,
    linear: bool,
    null: bool,
}

impl State {
    fn expected(self, case: Case, p: Probe, size: [usize; 2]) -> Vec<[u32; 4]> {
        let taps = |array: bool, channel: usize, offset| {
            p.taps(size, self.mode, offset, |xy| {
                if self.null {
                    return 0;
                }
                let c = if case == Case::Views && array {
                    [2, 0, 3, 1][channel]
                } else {
                    channel
                };
                let one = self.border == MTLSamplerBorderColor::OpaqueWhite
                    || (self.border == MTLSamplerBorderColor::OpaqueBlack && c == 3);
                match xy {
                    Some([x, y]) => case.pixel(array, if array { p.slice() } else { 0 }, x, y)[c],
                    None if case == Case::Views && !array && c == 3 => 1f32.to_bits(),
                    None if case == Case::Integer => u32::from(one),
                    None => (u32::from(one) as f32).to_bits(),
                }
            })
        };
        match case {
            Case::Color | Case::Views | Case::Unorm => vec![
                taps(false, 0, p.offset),
                taps(true, 1, [8, 9]),
                taps(true, 2, p.offset),
                std::array::from_fn(|i| {
                    taps(false, 3, [[-7, 11], p.offset, [0, -1], [9, 8]][i])[i]
                }),
                taps(false, 0, [-32, 31]),
            ],
            Case::Run => vec![
                taps(false, 0, p.offset),
                taps(false, 1, [-32, 31]),
                taps(false, 2, p.offset),
                taps(false, 3, [-32, 31]),
            ],
            Case::Integer => vec![taps(false, 0, p.offset), taps(true, 3, p.offset)],
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Grid {
    Stress,
    Loads,
}

fn run(g: &Gpu, k: &Kernel, case: Case, size: [usize; 2], grid: Grid) {
    let rs = signature();
    let layout = rs.layout();
    let images = [false, true].map(|a| case.image(g, size, a));
    let probes = oracle::probes(size, grid);
    let input = g.buffer(&bytes(
        &probes.iter().flat_map(|p| p.words()).collect::<Vec<_>>(),
    ));
    use MTLSamplerBorderColor as Border;
    let wrap = State {
        mode: [Mode::Repeat, Mode::MirrorRepeat],
        border: Border::TransparentBlack,
        linear: true,
        null: false,
    };
    let clamp = State {
        mode: [Mode::ClampToEdge; 2],
        linear: false,
        ..wrap
    };
    let states = [
        wrap, // The explicit-load reference wraps x and mirrors y.
        clamp,
        State {
            mode: [Mode::MirrorClampToEdge, Mode::Repeat],
            ..clamp
        },
        State {
            mode: [Mode::ClampToBorderColor; 2],
            border: Border::OpaqueWhite,
            ..wrap
        },
        State {
            mode: [Mode::ClampToBorderColor; 2],
            border: Border::OpaqueBlack,
            ..clamp
        },
        State {
            mode: [Mode::MirrorRepeat, Mode::ClampToBorderColor],
            ..clamp
        },
        State { null: true, ..wrap },
    ];
    let count = if grid == Grid::Loads { 1 } else { states.len() };
    for state in states.into_iter().take(count) {
        let expected: Vec<_> = probes
            .iter()
            .flat_map(|&p| state.expected(case, p, size))
            .collect();
        let d = MTLSamplerDescriptor::new();
        d.setSupportArgumentBuffers(true);
        d.setSAddressMode(state.mode[0]);
        d.setTAddressMode(state.mode[1]);
        d.setBorderColor(state.border);
        d.setMipFilter(MTLSamplerMipFilter::Nearest);
        if state.linear && case != Case::Integer {
            d.setMinFilter(MTLSamplerMinMagFilter::Linear);
            d.setMagFilter(MTLSamplerMinMagFilter::Linear);
            d.setMipFilter(MTLSamplerMipFilter::Linear);
        }
        d.setLodMinClamp(1.);
        let ordinary = g.device.newSamplerStateWithDescriptor(&d).unwrap();
        let samplers = g.table(&[Slot::sampler(rid(ordinary.gpuResourceID()), 0.)]);
        let out = g.buffer(&vec![0xcd; (expected.len() + 1) * 16]);
        let [a, b] = images.each_ref().map(|(_, view)| {
            if state.null {
                Slot::NULL
            } else {
                Slot::texture(rid(view.gpuResourceID()), 0., 0)
            }
        });
        let table = g.table(&[
            a,
            b,
            Slot::buffer(input.gpuAddress(), input.length() as u64),
            Slot::buffer(out.gpuAddress(), (expected.len() * 16) as u64),
        ]);
        let mut root = layout.new_argument_buffer();
        root.set_descriptor_table(layout, 0, table.gpuAddress());
        root.set_descriptor_table(layout, 1, samplers.gpuAddress());
        g.dispatch(
            k,
            &root.bytes,
            &[&input, &out, &samplers, &table],
            &[&images[0].0, &images[1].0],
            [(probes.len() / 8) as u32, 1, 1],
        );
        let got = read(&out);
        assert_eq!(&got[expected.len() * 4..], &[0xcdcdcdcd; 4]);
        let stride = expected.len() / probes.len();
        for (i, (&actual, &want)) in got.iter().zip(expected.as_flattened()).enumerate() {
            if case == Case::Views && f32::from_bits(want).is_nan() {
                assert!(f32::from_bits(actual).is_nan());
            } else {
                assert_eq!(
                    actual,
                    want,
                    "MSC={} {case:?} {size:?} {state:?} {:?}, output {} tap {}",
                    k.reference,
                    probes[i / 4 / stride],
                    i / 4 % stride,
                    i % 4
                );
            }
        }
    }
}

#[test]
#[ignore = "requires Metal 4 hardware"]
fn dispatch_gather_snap() {
    let g = Gpu::new();
    let rs = signature();
    let opts = CompileOptions::default();
    for case in [
        Case::Color,
        Case::Integer,
        Case::Unorm,
        Case::Run,
        Case::Views,
    ] {
        let req = CompileRequest::new(case.fixture(), Some(&rs), &opts);
        let tr = translate_with_passes(
            &req,
            Passes {
                gather_snap: true,
                gather_runs: true,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert!(tr.optimizations.iter().any(|o| o.pass == "gather_snap"));
        let k = g.native(&tr);
        run(&g, &k, case, [7, 5], Grid::Stress);
        if matches!(case, Case::Color | Case::Run) {
            for size in [[1, 1], [16383, 1], [1, 16384]] {
                run(&g, &k, case, size, Grid::Stress);
            }
        }
    }
}

#[test]
#[ignore = "requires Metal 4 hardware"]
fn dispatch_gather_runs() {
    let g = Gpu::new();
    let rs = signature();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(RUN, Some(&rs), &opts);
    let tr = translate_with_passes(
        &req,
        Passes {
            gather_runs: true,
            ..Passes::NONE
        },
    )
    .unwrap();
    assert!(tr.optimizations.iter().any(|o| o.pass == "gather_runs"));
    let k = g.native(&tr);
    for size in [[7, 5], [1, 1], [16383, 1], [1, 16384]] {
        run(&g, &k, Case::Run, size, Grid::Stress);
    }
}

#[test]
#[ignore = "requires Metal 4 hardware"]
fn dispatch_gathers() {
    let g = Gpu::new();
    for (case, size) in [
        (Case::Color, [7, 5]),
        (Case::Color, [1, 1]),
        (Case::Color, [2, 1]),
        (Case::Color, [16383, 1]),
        (Case::Color, [1, 16384]),
        (Case::Unorm, [7, 5]),
        (Case::Views, [7, 5]),
        (Case::Integer, [7, 5]),
    ] {
        for k in g.kernels(case.fixture(), &signature(), false) {
            run(&g, &k, case, size, Grid::Stress);
        }
    }
}

#[test]
#[ignore = "requires Metal 4 hardware and Metal Shader Converter"]
fn dispatch_gather_reference() {
    let g = Gpu::new();
    let rs = signature();
    let opts = CompileOptions::default();
    // Use a separate integer-load implementation. MSC's own wide gather
    // disagrees with D3D on this hardware (see texture/GATHER.md).
    let loads = include_bytes!("../../fixtures/gather_loads.dxil");
    let reference = g.reference(&CompileRequest::new(loads, Some(&rs), &opts));
    for k in g.kernels(COLOR, &rs, false).iter().chain([&reference]) {
        run(&g, k, Case::Color, [7, 5], Grid::Loads);
    }
}

#[test]
#[ignore = "requires the macOS Metal toolchain and Metal 4 hardware"]
fn dispatch_gathers_from_cache() {
    let g = Gpu::new();
    let mut cases = [Case::Color, Case::Integer].into_iter();
    replay_cache(&[COLOR, INTEGER].map(|b| (b, signature())), |shader| {
        let case = cases.next().unwrap();
        let size = [7, 5];
        run(&g, &g.metallib(shader), case, size, Grid::Stress);
    });
    assert!(cases.next().is_none());
}

#[test]
#[ignore = "requires Metal 4 hardware"]
fn dispatch_gather_switch() {
    let g = Gpu::new();
    let rs = signature();
    let layout = rs.layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(super::super::gather::SWITCH, Some(&rs), &opts);
    let sizes = [[7, 5], [13, 9]];
    let images = sizes.map(|size| Case::Run.image(&g, size, false));
    let desc = MTLSamplerDescriptor::new();
    desc.setSupportArgumentBuffers(true);
    desc.setSAddressMode(Mode::ClampToEdge);
    desc.setTAddressMode(Mode::ClampToEdge);
    let sampler = g.device.newSamplerStateWithDescriptor(&desc).unwrap();
    let samplers = g.table(&[Slot::sampler(rid(sampler.gpuResourceID()), 0.)]);
    for gather_switch in [false, true] {
        let t = translate_with_passes(
            &req,
            Passes {
                gather_runs: true,
                gather_switch,
                ..Passes::NONE
            },
        )
        .unwrap();
        let k = g.native(&t);
        for order in [[0, 1, 2], [2, 0, 1], [1, 2, 0]] {
            let [a, b, c] = order.map(|i: usize| {
                if i == 2 {
                    Slot::NULL
                } else {
                    Slot::texture(rid(images[i].1.gpuResourceID()), 0., 0)
                }
            });
            let len = 4 * 8 * 3 * 16;
            let out = g.buffer(&vec![0xcd; len + 16]);
            let table = g.table(&[a, b, c, Slot::buffer(out.gpuAddress(), len as u64)]);
            let mut root = layout.new_argument_buffer();
            root.set_descriptor_table(layout, 0, table.gpuAddress());
            root.set_descriptor_table(layout, 1, samplers.gpuAddress());
            g.dispatch(
                &k,
                &root.bytes,
                &[&out, &samplers, &table],
                &[&images[0].0, &images[1].0],
                [1, 1, 4],
            );
            let got = read(&out);
            assert_eq!(&got[len / 4..], &[0xcdcdcdcd; 4]);
            for (i, row) in got[..len / 4].chunks_exact(4).enumerate() {
                let channel = i % 3;
                let lane = i / 3;
                let p = Probe {
                    uv: [(lane % 8) as f32 / 8., 0.25],
                    layer: 0.,
                    offset: [0, 0],
                };
                let offset = if channel == 1 { [-1, 1] } else { [0, 0] };
                let mut want = match order.get(lane / 8) {
                    None => [((channel + 1) as f32 * 10.).to_bits(); 4],
                    Some(2) => [0; 4],
                    Some(&slot) => p.taps(sizes[slot], [Mode::ClampToEdge; 2], offset, |xy| {
                        let [x, y] = xy.unwrap();
                        Case::Run.pixel(false, 0, x, y)[channel]
                    }),
                };
                if channel == 0 {
                    want.reverse();
                }
                assert_eq!(row, want, "lane {lane} channel {channel} order {order:?}");
            }
        }
    }
}
