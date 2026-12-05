//! Check pixels and independent UAV counts, including uncovered helpers,
//! different iteration counts and neighbors which returned or discarded.
use super::super::super::convergence::gradients::{
    bindings, late_inputs, COMPUTED, HEAP, LOOPS, MASKED, VS,
};
use super::*;
use crate::{BackendKind, CompilerPolicy, ShaderPipeline, ShaderProducer};

const STAGES: [&[u8]; 5] = [VS, MASKED, COMPUTED, HEAP, LOOPS];

fn image(g: &Gpu, index: usize) -> Texture {
    let side = 16 << index;
    let d = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::RGBA32Float,
            side,
            side,
            true,
        )
    };
    d.setUsage(MTLTextureUsage::ShaderRead);
    d.setStorageMode(MTLStorageMode::Shared);
    let t = g.device.newTextureWithDescriptor(&d).unwrap();
    for mip in 0..t.mipmapLevelCount() {
        let n = side >> mip;
        let mut data = Vec::with_capacity(n * n);
        for y in 0..n {
            for x in 0..n {
                data.push([(10 + 10 * index + mip) as f32, x as f32, y as f32, 1.]);
            }
        }
        // A complete, tightly packed level, copied before the vector drops.
        unsafe {
            t.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(n, n),
                mip,
                NonNull::new(data.as_ptr().cast_mut().cast()).unwrap(),
                16 * n,
            );
        }
    }
    t
}

fn check_pixel(words: &[u32], p: usize, expected: [f32; 4], mode: u32) {
    let got = <[u32; 4]>::try_from(&words[4 * p..4 * p + 4])
        .unwrap()
        .map(f32::from_bits);
    assert_eq!(got, expected, "mode {mode}, pixel ({}, {})", p % 8, p / 8);
}

fn check_masked(targets: &[Vec<u32>], counts: &[u32], mode: u32, null: bool) {
    for (p, &count) in counts[..64].iter().enumerate() {
        let (x, y) = (p % 8, p / 8);
        let discard = x % 4 == 1 && y % 4 == 1;
        let skip = mode == 4 || (mode < 2 && x % 4 == 0 && y % 4 == 0);
        let visits = if mode >= 2 { 1 } else { 1 + (x + 2 * y) % 4 };
        assert_eq!(
            count,
            16 + if discard || skip { 0 } else { visits as u32 },
            "mode {mode}, effects at ({x}, {y})"
        );
        let (mut taps, mut slopes) = ([0.; 4], [0.; 4]);
        if !discard && skip {
            taps.fill(-1.);
            slopes.fill(-2.);
        } else if !discard {
            // The two triangles span 1 or 2 texture repeats across 8
            // pixels. This gives integral LODs on both 16 and 32 texels.
            let second = usize::from(x + y >= 7);
            let slope = (1 << second) as f32 / 8.;
            let tex = (mode as usize & 1) & x;
            let sampler = (mode as usize & 1) & y;
            let base = 10 + 10 * tex;
            let lod = 1 + second + tex + sampler;
            for j in 0..visits {
                slopes[0] += slope;
                slopes[1] += slope;
                slopes[3] += 1.;
                if null && tex == 1 {
                    continue;
                }
                let min_lod = if sampler == 0 { 0 } else { 3 };
                slopes[2] += (base + lod.max(min_lod)) as f32;
                let mip = (lod + (j & 1)).clamp(min_lod, 4 + tex);
                let n = (16 << tex) >> mip;
                let address = |pixel: usize, offset: i32| {
                    let uv = (pixel as f32 + 0.5) * slope + 1. / 64.;
                    let i = (uv * n as f32).floor() as i32 + offset;
                    if sampler == 0 {
                        i.clamp(0, n - 1)
                    } else {
                        i.rem_euclid(n)
                    }
                };
                taps[0] += (base + mip) as f32;
                taps[1] += address(x, 1) as f32;
                taps[2] += address(y, -1) as f32;
                taps[3] += 1.;
            }
        }
        check_pixel(&targets[0], p, taps, mode);
        check_pixel(&targets[1], p, slopes, mode);
    }
    assert_eq!(&counts[64..], &[GUARD; 4]);
}

fn check_computed(target: &[u32], mode: u32) {
    for p in 0..64 {
        let (x, y) = (p % 8, p / 8);
        let expected = if x % 4 == 1 && y % 4 == 1 {
            [0.; 4]
        } else if mode == 1 {
            // Only the implementation choice is tested here. A single
            // participant donates its temporary to all missing neighbors.
            if (x | y) & 1 != 0 {
                [-3.; 4]
            } else {
                [0., 0., 0., 10.]
            }
        } else if x & 2 != 0 {
            [-3.; 4]
        } else {
            // q = (x+.5)*(y+.5). Fine X changes between rows and fine Y
            // between columns. Native coarse X picks the upper row.
            [
                y as f32 + 0.5,
                x as f32 + 0.5,
                (y & !1) as f32 + 0.5,
                if x + y < 7 { 12. } else { 13. },
            ]
        };
        check_pixel(target, p, expected, mode);
    }
}

fn check_heap(target: &[u32]) {
    for p in 0..64 {
        let (x, y) = (p % 8, p / 8);
        let (tex, sampler) = (x & 1, y & 1);
        let second = usize::from(x + y >= 7);
        let uv = |i: usize| (i as f32 + 0.5) * (1 << second) as f32 / 8. + 1. / 64.;
        let lod = 1 + second + tex + sampler;
        let size = (16 << tex) >> lod;
        let address = |i| {
            let a = (uv(i) * size as f32).floor() as usize;
            if sampler == 0 {
                a.min(size - 1)
            } else {
                a % size
            }
        };
        // The 4x2 depth chain has LOD -1 or 0 before its +1 sampler bias.
        // Round array layers 0.5 and 1.25 to 0 and 1, respectively.
        let coord = |i, n: usize| ((uv(i) * n as f32).floor() as usize).min(n - 1);
        let d = images::depth(tex, second, coord(x, 4 >> second), coord(y, 2 >> second));
        let pass = if sampler == 0 { 0.5 <= d } else { 0.5 > d };
        check_pixel(
            target,
            p,
            [
                (10 + 10 * tex + lod) as f32,
                address(x) as f32,
                address(y) as f32,
                u8::from(pass) as f32,
            ],
            5,
        );
    }
}

fn repeat(g: &Gpu, min_lod: f32) -> Retained<Obj<dyn MTLSamplerState>> {
    let sd = MTLSamplerDescriptor::new();
    sd.setSupportArgumentBuffers(true);
    sd.setMipFilter(MTLSamplerMipFilter::Nearest);
    sd.setLodMinClamp(min_lod);
    sd.setSAddressMode(MTLSamplerAddressMode::Repeat);
    sd.setTAddressMode(MTLSamplerAddressMode::Repeat);
    g.device.newSamplerStateWithDescriptor(&sd).unwrap()
}

fn draw_tables(g: &Gpu, stages: [&Library; 2], mode: u32, null: bool, computed: bool) {
    let rs = bindings();
    let l = rs.layout();
    let textures = [image(g, 0), image(g, 1)];
    let clamp = nearest(g);
    let repeat = repeat(g, 3.);
    let samplers = g.table(&[
        Slot::NULL,
        Slot::sampler(rid(clamp.gpuResourceID()), 0.),
        Slot::sampler(rid(repeat.gpuResourceID()), 1.),
    ]);
    eprintln!("table mode={mode} null={null} computed={computed}");
    let mut initial = [0; 68];
    initial[64..].fill(GUARD);
    let effects = g.buffer(&bytes(&initial));
    let texture = |i: usize| Slot::texture(rid(textures[i].gpuResourceID()), 0., 0);
    let views = g.table(&[
        Slot::NULL,
        texture(0),
        if null { Slot::NULL } else { texture(1) },
        Slot::buffer(effects.gpuAddress(), 64 * 4),
    ]);
    let mut args = l.new_argument_buffer();
    args.set_constants(l, 0, 0, &[mode, 0, 0, 0]);
    args.set_descriptor_table(l, 1, views.gpuAddress());
    args.set_descriptor_table(l, 2, samplers.gpuAddress());
    let formats = [MTLPixelFormat::RGBA32Float; 2];
    let n = if computed { 1 } else { 2 };
    let targets = render_with(
        g,
        stages,
        &args.bytes,
        &[],
        (&[views, samplers.clone(), effects.clone()], &textures),
        &formats[..n],
    );
    if !computed {
        check_masked(&targets, &read(&effects), mode, null);
    } else {
        assert_eq!(read(&effects), initial);
        check_computed(&targets[0], mode);
    }
}

fn draw_loops(g: &Gpu, stages: [&Library; 2]) {
    let rs = bindings();
    let l = rs.layout();
    let mut counts = [0u32; 68];
    counts[64..].fill(GUARD);
    let effects = g.buffer(&bytes(&counts));
    let views = g.table(&[
        Slot::NULL,
        Slot::NULL,
        Slot::NULL,
        Slot::buffer(effects.gpuAddress(), 64 * 4),
    ]);
    let mut args = l.new_argument_buffer();
    args.set_descriptor_table(l, 1, views.gpuAddress());
    let targets = render_with(
        g,
        stages,
        &args.bytes,
        &[],
        (&[views, effects.clone()], &[]),
        &[MTLPixelFormat::RGBA32Float],
    );
    let mut pixels = Vec::new();
    for (p, count) in counts[..64].iter_mut().enumerate() {
        let (x, y) = (p as u32 % 8, p as u32 / 8);
        let pixel = if x & 3 == 0 {
            [-1., -2., -3., -4.]
        } else {
            let (mut a, mut b) = (x + 1, y + 11);
            for k in 0..=y % 3 {
                for i in 0..(x + k) % 5 {
                    for j in 0..=(y + i) % 3 {
                        *count += a + if (j ^ k) & 1 != 0 { b } else { 0 };
                        std::mem::swap(&mut a, &mut b);
                    }
                }
            }
            // Both slopes are exact powers of two, including at the
            // shared diagonal where a helper belongs to this primitive.
            let slope = if x + y < 7 { 0.125 } else { 0.25 };
            [a as f32, b as f32, (1 + y % 3) as f32 * slope, slope]
        };
        pixels.extend(pixel.map(f32::to_bits));
    }
    assert_eq!(targets[0], pixels);
    assert_eq!(read(&effects), counts);
    eprintln!("nested loops matched all 64 pixels, atomic sums and four guards");
}

fn draw_cases(g: &Gpu, load: impl Fn(&[u8]) -> Library) {
    let [vs, masked, computed, heap, loops] = STAGES.map(load);
    draw_loops(g, [&vs, &loops]);
    // Even modes keep a single descriptor pair. Odd modes exercise
    // independent selection, including the null guard.
    for (mode, null) in [
        (0, false),
        (1, false),
        (1, true),
        (2, false),
        (3, false),
        (4, true),
    ] {
        draw_tables(g, [&vs, &masked], mode, null, false);
    }
    for mode in [0, 1] {
        draw_tables(g, [&vs, &computed], mode, false, true);
    }

    let rs = bindings();
    let l = rs.layout();
    let clamp = nearest(g);
    let repeat = repeat(g, 0.);
    eprintln!("direct heaps, four pairs and comparison sampling");
    let depth = images::depth_image(g, true);
    let compare = |f| {
        let sd = MTLSamplerDescriptor::new();
        sd.setSupportArgumentBuffers(true);
        sd.setMipFilter(MTLSamplerMipFilter::Nearest);
        sd.setCompareFunction(f);
        g.device.newSamplerStateWithDescriptor(&sd).unwrap()
    };
    let le = compare(MTLCompareFunction::LessEqual);
    let gt = compare(MTLCompareFunction::Greater);
    let images = [image(g, 0), image(g, 1), depth];
    let resources = g.table(
        &images
            .each_ref()
            .map(|t| Slot::texture(rid(t.gpuResourceID()), 0., 0)),
    );
    let filters = g.table(&[
        Slot::sampler(rid(clamp.gpuResourceID()), 0.),
        Slot::sampler(rid(repeat.gpuResourceID()), 1.),
        Slot::sampler(rid(le.gpuResourceID()), 1.),
        Slot::sampler(rid(gt.gpuResourceID()), 1.),
    ]);
    let targets = render_with(
        g,
        [&vs, &heap],
        &l.new_argument_buffer().bytes,
        &[resources, filters],
        (&[], &images),
        &[MTLPixelFormat::RGBA32Float],
    );
    check_heap(&targets[0]);
}

#[test]
#[ignore = "requires physical Metal 4"]
fn differentiated_pixels_and_side_effects() {
    let g = Gpu::new();
    let rs = bindings();
    let opts = CompileOptions::default();
    for passes in [Passes::NONE, Passes::default()] {
        draw_cases(&g, |dxil| {
            let req = CompileRequest::new(dxil, Some(&rs), &opts);
            let t = translate_with_passes(&req, passes).unwrap();
            (g.native_library(&t), t.reflection)
        });
        let vs = translate_with_passes(&CompileRequest::new(VS, Some(&rs), &opts), passes).unwrap();
        let ps = late_inputs(passes);
        let libs = [vs, ps].map(|t| (g.native_library(&t), t.reflection));
        eprintln!("two returns with branch-local input reads");
        draw_tables(&g, libs.each_ref(), 1, false, false);
    }
}

#[test]
#[ignore = "requires physical Metal 4 and offline Metal tools"]
fn cache_only_pixels() {
    use std::{env, fs, process::Command};
    let rs = bindings();
    let opts = CompileOptions::default();
    let request = |dxil| CompileRequest::new(dxil, Some(&rs), &opts);
    let replay = BackendKind::from_env() == Some(BackendKind::CacheOnly);
    let dir = if replay {
        std::path::PathBuf::from(env::var_os("PORT_SHADER_CACHE").unwrap())
    } else {
        let dir = env::temp_dir().join(format!("pf-quad-cache-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        dir
    };
    let p = if replay {
        ShaderPipeline::global().unwrap()
    } else {
        let build = ShaderPipeline::for_native_export(&dir).unwrap();
        let mut expected = String::new();
        for dxil in STAGES {
            let req = request(dxil);
            let shader = build.compile(&req).unwrap();
            assert_eq!(shader.key, req.cache_key(build.converter_fingerprint()));
            assert_eq!(shader.producer, ShaderProducer::NativeDxil);
            expected.push_str(&format!(
                "{:032x} {:032x}\n",
                shader.key,
                crate::hash::hash128(&shader.metallib)
            ));
        }
        assert_eq!(build.stats().compiles as usize, STAGES.len());
        fs::write(dir.join("expected"), expected).unwrap();
        let empty = dir.join("empty");
        fs::create_dir(&empty).unwrap();
        let test = std::thread::current().name().unwrap().to_owned();
        let output = Command::new(env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                &test,
                "--test-threads=1",
                "--nocapture",
            ])
            .env("HOME", &empty)
            .env("PATH", &empty)
            .env("PORT_SHADER_BACKEND", "cache-only")
            .env("PORT_SHADER_COMPILER", "native")
            .env("PORT_SHADER_CACHE", &dir)
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_SHADER_MANIFEST", "0")
            .env("PORT_SHADER_FINGERPRINT", build.converter_fingerprint())
            .env("METAL_IRCONVERTER_DYLIB", empty.join("missing"))
            .output()
            .unwrap();
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("quad cache replay complete"),
            "{stdout}"
        );
        fs::remove_dir_all(dir).unwrap();
        return;
    };
    assert_eq!(p.backend(), BackendKind::CacheOnly);
    assert_eq!(p.policy(), CompilerPolicy::Native);
    assert!(p.cache().fallback_dir().is_none());
    let mut observed = String::new();
    for dxil in STAGES {
        let req = request(dxil);
        let shader = p.compile(&req).unwrap();
        assert_eq!(shader.key, req.cache_key(p.converter_fingerprint()));
        assert_eq!(shader.producer, ShaderProducer::NativeDxil);
        observed.push_str(&format!(
            "{:032x} {:032x}\n",
            shader.key,
            crate::hash::hash128(&shader.metallib)
        ));
    }
    assert_eq!(observed, fs::read_to_string(dir.join("expected")).unwrap());
    eprintln!("exact disk keys and library hashes\n{observed}");
    let other = CompileOptions {
        metal_function_name: Some("other_fragment".into()),
        ..opts.clone()
    };
    let miss = p
        .compile(&CompileRequest::new(MASKED, Some(&rs), &other))
        .err()
        .unwrap();
    assert!(miss.to_string().contains("cache miss"), "{miss}");
    let g = Gpu::new();
    draw_cases(&g, |dxil| {
        let shader = p
            .compile(&CompileRequest::new(dxil, Some(&rs), &opts))
            .unwrap();
        (g.load_library(&shader), shader.reflection.clone())
    });
    let stats = p.stats();
    assert_eq!(
        (
            stats.disk_hits as usize,
            stats.compiles,
            stats.disk_bytes_written
        ),
        (STAGES.len(), 0, 0)
    );
    println!("quad cache replay complete");
}
