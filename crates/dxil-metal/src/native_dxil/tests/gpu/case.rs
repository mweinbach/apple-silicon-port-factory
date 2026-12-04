//! Read a caller-supplied numerical oracle for a trusted original image
//! kernel. See the module guide for the small input format. Nothing here
//! infers application semantics or produces the expected image.
use super::*;
use std::{fs, path::PathBuf};

const GUARD: u32 = 0xcdcdcdcd;

fn words(data: &[u8]) -> Vec<u32> {
    assert!(data.len().is_multiple_of(4));
    data.chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect()
}

fn check(actual: &[u32], lower: &[u32], upper: &[u32]) {
    assert_eq!(actual.len(), lower.len());
    assert_eq!(actual.len(), upper.len());
    let mut guards = 0;
    let mut intervals = 0;
    for (i, ((&bits, &lo), &hi)) in actual.iter().zip(lower).zip(upper).enumerate() {
        if lo == hi {
            assert_eq!(bits, lo, "exact output word {i}");
            guards += usize::from(lo == GUARD);
        } else {
            intervals += 1;
            let [v, a, b] = [bits, lo, hi].map(f32::from_bits);
            assert!(
                a.is_finite() && b.is_finite() && (a..=b).contains(&v),
                "word {i}: {v} outside [{a}, {b}]"
            );
        }
    }
    assert!(guards > 0 && guards < actual.len());
    assert!(actual.iter().any(|&w| w != GUARD), "no writes");
    eprintln!(
        "{} words, {guards} exact guards, {intervals} finite intervals",
        actual.len()
    );
}

fn output(g: &Gpu, kind: ResourceKind, w: usize, h: usize, layers: usize) -> Texture {
    let d = MTLTextureDescriptor::new();
    d.setTextureType(match kind {
        ResourceKind::Texture2d { component: 9 } if layers == 1 => MTLTextureType::Type2D,
        ResourceKind::Texture2dArray { component: 9 } => MTLTextureType::Type2DArray,
        _ => panic!("expected float 2D or array output"),
    });
    d.setPixelFormat(MTLPixelFormat::RGBA32Float);
    d.setStorageMode(MTLStorageMode::Shared);
    d.setUsage(MTLTextureUsage::ShaderWrite);
    unsafe {
        d.setWidth(w);
        d.setHeight(h);
        d.setArrayLength(layers);
    }
    g.device.newTextureWithDescriptor(&d).unwrap()
}

fn run(reference: bool) {
    let dir =
        PathBuf::from(std::env::var_os("PORT_NATIVE_DXIL_CASE").expect("trusted case directory"));
    let text = |file| fs::read_to_string(dir.join(file)).unwrap();
    let hash = u128::from_str_radix(text("shader").trim(), 16).unwrap();
    let [gx, gy, gz, w, h, layers]: [u32; 6] = text("shape")
        .split_whitespace()
        .map(|s| s.parse().unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert!([gx, gy, gz, w, h, layers].iter().all(|&n| n != 0));
    let (w, h, layers) = (w as usize, h as usize, layers as usize);
    let data = |file| words(&fs::read(dir.join(file)).unwrap());
    let cb = data("cbv");
    let src = data("srv");
    let lower = data("expected");
    let upper = if dir.join("upper").try_exists().unwrap() {
        data("upper")
    } else {
        lower.clone()
    };
    assert_eq!(
        w.checked_mul(h)
            .and_then(|n| n.checked_mul(layers))
            .and_then(|n| n.checked_mul(4)),
        Some(lower.len())
    );
    assert_eq!(upper.len(), lower.len());

    let (blob, rs) = original_compute(hash);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(&blob, Some(&rs), &opts);
    let t = translate(&req).unwrap();
    assert!(
        !t.optimizations.is_empty(),
        "choose a case with actual optional edits"
    );
    assert_eq!(t.access, translate_unoptimized(&req).unwrap().access);
    assert_eq!(t.access.len(), 3);
    let find = |class| t.access.iter().find(|r| r.class == class).unwrap();
    let (c, s, u) = (find(Class::Cbv), find(Class::Srv), find(Class::Uav));
    assert!(c.read && s.read && !s.sampled && u.write && !u.read);
    let ResourceKind::ConstantBuffer { bytes: size } = c.kind else {
        panic!("expected CBV")
    };
    assert!(cb.len().is_multiple_of(64) && cb.len() * 4 >= size as usize);
    let g = Gpu::new();
    let input = match s.kind {
        ResourceKind::Raw | ResourceKind::Structured { .. } => None,
        ResourceKind::Texture2d { component } => {
            let format = match component {
                4 => MTLPixelFormat::RGBA32Sint,
                5 => MTLPixelFormat::RGBA32Uint,
                9 => MTLPixelFormat::RGBA32Float,
                _ => panic!("expected 32-bit color input"),
            };
            let tex = g.texture(format, w, h, MTLTextureUsage::ShaderRead);
            upload(&tex, &src);
            Some(tex)
        }
        _ => panic!("expected raw, structured or 2D color input"),
    };
    let dst = output(&g, u.kind, w, h, layers);
    let mut textures = vec![&dst];
    let mut buffers = vec![g.buffer(&bytes(&cb))];
    let buffer = |b: &Buffer| Slot::buffer(b.gpuAddress(), b.length() as u64);
    let texture = |t: &Texture| Slot::texture(rid(t.gpuResourceID()), 0., 0);
    let source = if let Some(tex) = &input {
        textures.push(tex);
        texture(tex)
    } else {
        buffers.push(g.buffer(&bytes(&src)));
        buffer(&buffers[1])
    };
    let entries = [(c, buffer(&buffers[0])), (s, source), (u, texture(&dst))];
    let root = captured_root(&g, &rs, &entries, &mut buffers);
    eprintln!(
        "original {hash:032x}, optional edits {}",
        t.optimizations.len()
    );
    let mut baseline: Option<Vec<u32>> = None;
    for k in g.kernels(&blob, &rs, reference) {
        for z in 0..layers {
            images::put(&dst, z, 0, &vec![[GUARD; 4]; w * h]);
        }
        g.dispatch(
            &k,
            &root,
            &buffers.iter().collect::<Vec<_>>(),
            &textures,
            [gx, gy, gz],
        );
        assert_eq!(read(&buffers[0]), cb);
        if let Some(tex) = &input {
            assert_eq!(read_texture(tex), src);
        } else {
            assert_eq!(read(&buffers[1]), src);
        }
        let actual = (0..layers)
            .flat_map(|z| images::get(&dst, z))
            .flatten()
            .collect::<Vec<_>>();
        check(&actual, &lower, &upper);
        let Some(base) = &baseline else {
            baseline = Some(actual);
            continue;
        };
        let mut different = 0;
        let mut max_delta = 0f32;
        for (&a, &b) in actual.iter().zip(base.iter()) {
            if a != b {
                different += 1;
                max_delta = max_delta.max((f32::from_bits(a) - f32::from_bits(b)).abs());
            }
        }
        eprintln!(
            "reference={}, {different} words differ from baseline, max absolute difference {max_delta:e}",
            k.reference
        );
        if !k.reference {
            assert_eq!(different, 0, "optimization changed a result bit");
        }
    }
}

#[test]
#[ignore = "requires a trusted image case, its portable manifest and Metal 4"]
fn dispatch_from_manifest() {
    run(false);
}

#[test]
#[ignore = "requires a trusted image case, its portable manifest, Metal 4 and reference converter"]
fn compare_from_manifest() {
    run(true);
}
