//! Opt-in offline and physical-device checks. Replay opens only the saved
//! library and JSON. The input and reference computations live in oracle.rs.
use super::*;
use crate::spirv_metal::{MetalTarget, MetalToolchain};
use objc2::{rc::Retained, runtime::ProtocolObject as Obj};
use objc2_metal::*;
use std::ptr::NonNull;

const TARGET: MetalTarget = MetalTarget::macos(26, 0);
const SIDE: usize = 64;
const GUARD: u32 = 0xcdcd_cdcd;

fn dir() -> PathBuf {
    PathBuf::from(env::var_os("PORT_SHADER_CACHE").expect("private proof directory"))
        .join("geometry-proof")
}

struct Diagnostics;
impl log::Log for Diagnostics {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Warn
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            eprintln!("{} {}", r.level(), r.args());
        }
    }
    fn flush(&self) {}
}

#[test]
#[ignore = "requires Vulkan-Samples, spirv-val, private cache directory and Xcode Metal tools"]
fn offline() {
    if log::set_logger(&Diagnostics).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
    let tools = MetalToolchain::discover(TARGET).unwrap();
    fs::create_dir_all(dir()).unwrap();
    let save = |name: &str, t: Translation| {
        eprintln!("offline {name}");
        let file = dir().join(name);
        fs::write(file.with_extension("metal"), &t.msl).unwrap();
        let bytes = tools.compile(&t.msl).unwrap();
        let record = serde_json::json!({
            "library_hash":digest(&bytes),
            "interface":t.interface, "functions":t.functions
        });
        fs::write(file.with_extension("metallib"), bytes).unwrap();
        fs::write(
            file.with_extension("json"),
            serde_json::to_vec_pretty(&record).unwrap(),
        )
        .unwrap();
    };
    external(|name, stages| {
        for (tag, group) in [
            ("g", &stages[1..2]),
            ("gf", &stages[1..]),
            ("vg", &stages[..2]),
            ("vgf", stages),
        ] {
            save(&format!("{name}-{tag}"), translate(group).unwrap());
        }
    });
    let f = fixture::fragment(3);
    validate(&f);
    save("arrays", fixture::array_program());
    for (name, input) in [("point_input", Input::Points), ("line_input", Input::Lines)] {
        let g = fixture::with_input(input, Output::LineStrip, 10);
        validate(&g);
        save(
            name,
            translate(&[Stage {
                specialization: &[(7, 19)],
                ..stage(&g, Model::Geometry)
            }])
            .unwrap(),
        );
    }
    for (name, output, max) in [
        ("points", Output::Points, 10),
        ("lines", Output::LineStrip, 10),
        ("triangles", Output::TriangleStrip, 10),
        ("overflow", Output::TriangleStrip, 3),
    ] {
        let g = fixture::geometry(output, max);
        validate(&g);
        save(name, fixture::group(&g, &f).unwrap());
    }
}

fn load(device: &Obj<dyn MTLDevice>, name: &str) -> Pipelines {
    let file = dir().join(name);
    let record: serde_json::Value =
        serde_json::from_slice(&fs::read(file.with_extension("json")).unwrap()).unwrap();
    let bytes = fs::read(file.with_extension("metallib")).unwrap();
    TARGET.check_deployment(&bytes).unwrap();
    assert_eq!(record["library_hash"], digest(&bytes));
    let value = &record["interface"];
    let i: Interface = serde_json::from_value(value.clone()).unwrap();
    let functions: Vec<Function> = serde_json::from_value(record["functions"].clone()).unwrap();
    let lib = crate::vulkan_shader::program::load_library(device, &bytes).unwrap();
    link(device, &lib, &functions, value).unwrap();
    let mut other = i.clone();
    other.stages[0].entry.push('x');
    // A consistent but different interface/export pair must still fail
    // against these library bytes.
    assert!(link(
        device,
        &lib,
        &other.functions().unwrap(),
        &serde_json::to_value(other).unwrap()
    )
    .is_err());
    Pipelines::build(device, &lib, &functions, value).unwrap()
}

#[test]
#[ignore = "run after offline, with PORT_SHADER_BACKEND=cache-only and Metal validation"]
fn replay() {
    assert!(crate::cache::source_compilation_disabled());
    assert!(MetalToolchain::discover(TARGET).is_err());
    let device = MTLCreateSystemDefaultDevice().expect("physical Metal 4 device");
    eprintln!("geometry replay on {}", device.name());
    for (name, _) in samples() {
        for tag in ["g", "gf", "vg", "vgf"] {
            let key = format!("{name}-{tag}");
            eprintln!("link {key}");
            let p = load(&device, &key);
            assert_eq!(p.interface().renders(), tag.ends_with('f'));
            execute(&device, &p, &name);
        }
    }
    for name in [
        "arrays",
        "point_input",
        "line_input",
        "points",
        "lines",
        "triangles",
        "overflow",
    ] {
        eprintln!("link {name}");
        let p = load(&device, name);
        execute(&device, &p, name);
    }
}

mod oracle;

fn submit(device: &Obj<dyn MTLDevice>, bound: &Bound<'_>, target: Option<&Obj<dyn MTLTexture>>) {
    let set = device
        .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
        .unwrap();
    bound.add_residency(&set);
    if let Some(t) = target {
        set.addAllocation(Obj::from_ref(t));
    }
    set.commit();
    let queue = device.newMTL4CommandQueue().unwrap();
    let allocator = device.newCommandAllocator().unwrap();
    let cb = device.newCommandBuffer().unwrap();
    cb.beginCommandBufferWithAllocator(&allocator);
    cb.useResidencySet(&set);
    if let Some(t) = target {
        let clear = MTLClearColor {
            red: 0.,
            green: 0.,
            blue: 0.,
            alpha: 0.,
        };
        // Reject the wrong format before using a texture on the GPU.
        let wrong = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RGBA8Unorm,
                1,
                1,
                false,
            )
        };
        wrong.setUsage(MTLTextureUsage::RenderTarget);
        let wrong = device.newTextureWithDescriptor(&wrong).unwrap();
        assert!(bound.check_target(&wrong).is_err());
        // Expansion completed and was read back in full before this submission.
        unsafe {
            bound.draw(&cb, t, Some(clear)).unwrap();
        }
    } else {
        let enc = cb.computeCommandEncoder().unwrap();
        // Dedicated resident views, exact input layout, wait below.
        unsafe {
            bound.expand(&enc);
        }
        enc.endEncoding();
    }
    cb.endCommandBuffer();
    let done = device.newSharedEvent().unwrap();
    let mut command = NonNull::from(&*cb);
    unsafe {
        queue.commit_count(NonNull::from(&mut command), 1);
    }
    queue.signalEvent_value(Obj::from_ref(&*done), 1);
    assert!(
        done.waitUntilSignaledValue_timeoutMS(1, 30000),
        "GPU timeout"
    );
}

fn execute(device: &Obj<dyn MTLDevice>, p: &Pipelines, name: &str) {
    let i = p.interface();
    let case = oracle::case(i, name);
    let buffer = |n| {
        device
            .newBufferWithLength_options(n, MTLResourceOptions::StorageModeShared)
            .unwrap()
    };
    let buffers: Vec<Retained<Obj<dyn MTLBuffer>>> = case
        .words
        .iter()
        .enumerate()
        .map(|(slot, words)| {
            let b = buffer(words.len() * 4);
            // Shared buffers are CPU-exclusive until submit.
            let data = unsafe {
                std::slice::from_raw_parts_mut(b.contents().as_ptr().cast::<u32>(), words.len())
            };
            for (dst, w) in data.iter_mut().zip(words) {
                *dst = if (1..=3).contains(&slot) {
                    GUARD
                } else {
                    w.bits()
                };
            }
            b
        })
        .collect();
    assert!(p
        .bind(case.primitives, &buffers[..buffers.len() - 1])
        .is_err());
    let mut bad = buffers.clone();
    bad[1] = buffer(4);
    assert!(p.bind(case.primitives, &bad).is_err());
    let shared = buffer(buffers[1].length().max(buffers[2].length()));
    bad[1] = shared.clone();
    bad[2] = shared;
    assert!(p.bind(case.primitives, &bad).is_err());
    let bound = p.bind(case.primitives, &buffers).unwrap();
    submit(device, &bound, None);
    for (slot, (b, expected)) in buffers.iter().zip(&case.words).enumerate() {
        // Includes immutable inputs, every emitted lane, cut markers, list
        // indices, indirect records, unused capacity and trailing guards.
        let actual = unsafe {
            std::slice::from_raw_parts(b.contents().as_ptr().cast::<u32>(), expected.len())
        };
        for (n, (&got, want)) in actual.iter().zip(expected).enumerate() {
            assert!(
                want.matches(got),
                "slot {slot} word {n}: expected {want:?}, got {got:#x} ({})",
                f32::from_bits(got)
            );
        }
    }
    // Completed shared draw records include a diagnostic for bounded overflow.
    let draws = unsafe {
        std::slice::from_raw_parts(
            buffers[3].contents().as_ptr().cast::<u32>(),
            buffers[3].length() / 4,
        )
    };
    assert!(bound.check_results(&draws[..1]).is_err());
    if name == "overflow" {
        assert!(bound
            .check_results(draws)
            .unwrap_err()
            .to_string()
            .contains("exceeded OutputVertices"));
        return;
    }
    bound.check_results(draws).unwrap();
    if !i.renders() {
        return;
    }
    let d = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::RGBA32Float,
            SIDE,
            SIDE,
            false,
        )
    };
    d.setStorageMode(MTLStorageMode::Shared);
    d.setUsage(MTLTextureUsage::RenderTarget);
    let target = device.newTextureWithDescriptor(&d).unwrap();
    submit(device, &bound, Some(&target));
    let mut pixels = vec![[0.0f32; 4]; SIDE * SIDE];
    let region = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width: SIDE,
            height: SIDE,
            depth: 1,
        },
    };
    // Render completed and each shared row contains SIDE float4 values.
    unsafe {
        target.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::new(pixels.as_mut_ptr().cast()).unwrap(),
            SIDE * 16,
            region,
            0,
        );
    }
    case.check_image(&pixels);
}
