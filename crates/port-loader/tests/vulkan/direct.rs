//! Exact external inputs plus locally authored ABI controls. Run
//! the same Windows image through upstream conversion and the direct bridge.
use super::*;
use dxil_metal::{
    hash::hash128,
    spirv_metal::MetalTarget,
    vulkan_store::{self, Capture, Store},
};

fn authored(wgsl: &str) -> Vec<u32> {
    use naga::{back::spv, valid::*};
    let module = naga::front::wgsl::parse_str(wgsl).unwrap();
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap();
    spv::write_vec(
        &module,
        &info,
        &spv::Options {
            lang_version: (1, 3),
            flags: spv::WriterFlags::empty(),
            zero_initialize_workgroup_memory: spv::ZeroInitializeWorkgroupMemoryMode::None,
            ..Default::default()
        },
        None,
    )
    .unwrap()
}

fn inputs(samples: &Path) -> Vec<(&'static str, Vec<u32>)> {
    let mut shaders = Vec::new();
    for (label, file, hash) in [
        ("TRI_V", "triangle.vert", "ce3b705e8360f0f16ea76d5bcfddc103"),
        ("TRI_F", "triangle.frag", "ad78f697008a53ad180373d6fd749629"),
        ("UI_V", "imgui.vert", "b01a7f60851320a1446087054e1a0a5a"),
        ("UI_F", "imgui.frag", "c8a25384aaefe2add4777bb5fbcc1e9d"),
        (
            "SEP_V",
            "separate_image_sampler/glsl/separate_image_sampler.vert",
            "23eaa3ee38403d036d6e5a527139fda0",
        ),
        (
            "SEP_F",
            "separate_image_sampler/glsl/separate_image_sampler.frag",
            "c04365190246ecbb89b02cf8fc1231f0",
        ),
        (
            "FORCES",
            "compute_nbody/glsl/particle_calculate.comp",
            "96af51d09871bd8d56cda8db35f9b91c",
        ),
        (
            "PARTICLE",
            "compute_nbody/glsl/particle_integrate.comp",
            "d0105d3f9c19c6842a387cbbcf4587d5",
        ),
    ] {
        let bytes = std::fs::read(samples.join(format!("{file}.spv"))).unwrap();
        assert_eq!(
            format!("{:032x}", hash128(&bytes)),
            hash,
            "unexpected input {file}"
        );
        shaders.push((
            label,
            bytes
                .chunks_exact(4)
                .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
                .collect(),
        ));
    }
    shaders.push((
        "PREFIX",
        authored(
            "@group(0) @binding(1) var<storage, read_write> mark: u32; \
                  @compute @workgroup_size(1) fn main() { mark = 0x13579bdfu; }",
        ),
    ));
    shaders.push((
        "LENGTH",
        authored(include_str!(
            "../../../dxil-metal/tests/fixtures/vulkan_lengths.wgsl"
        )),
    ));
    shaders.push((
        "DYNAMIC",
        authored(include_str!(
            "../../../dxil-metal/tests/fixtures/vulkan_dynamic.wgsl"
        )),
    ));
    shaders.push((
        "RASTER_V",
        authored(include_str!(
            "../../../dxil-metal/tests/fixtures/vulkan_raster_vertex.wgsl"
        )),
    ));
    shaders.push((
        "RASTER_F",
        authored(include_str!(
            "../../../dxil-metal/tests/fixtures/vulkan_raster_fragment.wgsl"
        )),
    ));
    shaders
}

fn validate(dir: &Path, inputs: &[(&str, Vec<u32>)]) {
    let Some(val) = std::env::var_os("PORT_TEST_SPIRV_VAL") else {
        return;
    };
    for (label, words) in inputs {
        let path = dir.join(format!("{label}.spv"));
        std::fs::write(
            &path,
            words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert!(
            Command::new(&val)
                .args(["--target-env", "vulkan1.1"])
                .arg(path)
                .status()
                .unwrap()
                .success(),
            "{label}"
        );
    }
}

fn has_metadata(driver: &Path) -> bool {
    let nm = Command::new("nm").arg("-gU").arg(driver).output().unwrap();
    assert!(nm.status.success());
    String::from_utf8_lossy(&nm.stdout).contains("_portSetShaderMetadataMVK1")
}

fn diagnostic(log: &str) -> String {
    log.lines()
        .filter(|l| !l.contains("PIXELS "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn compare(actual: Vec<Vec<u32>>, reference: &[Vec<u32>]) {
    assert_eq!(actual.len(), reference.len());
    for (i, (a, b)) in actual.iter().zip(reference).enumerate() {
        assert_eq!(a.len(), b.len());
        for (p, (x, y)) in a.iter().zip(b).enumerate() {
            assert_eq!(x, y, "image {i} pixel ({},{})", p % 32, p / 32);
        }
    }
}

fn pixels(log: &str, flip: bool) -> Vec<Vec<u32>> {
    let mut images = vec![vec![None; 1024]; 5];
    for row in log
        .lines()
        .filter_map(|s| s.split_once("PIXELS ").map(|(_, p)| p))
    {
        let mut fields = row.split_whitespace();
        let i: usize = fields.next().unwrap().parse().unwrap();
        let y: usize = fields.next().unwrap().parse().unwrap();
        let row = fields.next().unwrap();
        assert_eq!(row.len(), 256);
        for x in 0..32 {
            let value = u32::from_str_radix(&row[8 * x..8 * x + 8], 16).unwrap();
            if let Some(old) = images[i][32 * y + x].replace(value) {
                assert_eq!(old, value);
            }
        }
    }
    let images: Vec<Vec<u32>> = images
        .into_iter()
        .map(|im| im.into_iter().map(|p| p.expect("missing pixel")).collect())
        .collect();
    let corners = [0xff1020ffu32, 0xff30ff40, 0xffff5060, 0xff8070a0];
    for y in 0..32 {
        let row = if flip { y } else { 31 - y };
        for x in 0..32 {
            let i = row * 32 + x;
            let texel = corners[usize::from(x >= 16) + 2 * usize::from(y >= 16)];
            assert_eq!(images[2][i], texel, "separate ({x},{y})");
            for (c, scale) in [255, 64, 128, 255].into_iter().enumerate() {
                let expected = (u32::from(texel.to_le_bytes()[c]) * scale + 127) / 255;
                assert!(
                    expected.abs_diff(images[1][i].to_le_bytes()[c] as u32) <= 1,
                    "UI ({x},{y}) channel {c}"
                );
            }
            let rgba = images[3][i].to_le_bytes();
            assert_eq!(
                rgba,
                [49, x as u8, row as u8, if flip { 128 } else { 255 }],
                "raster ({x},{y})"
            );
            let unit = |v: usize| ((2 * v + 1) * 255 + 32) / 64;
            let gradient = images[4][i].to_le_bytes();
            // Screen weights are (1-u/2-v/2, u/2, v/2) at this pixel.
            // Divide each by that corner's clip W (1, 2, 4) and normalize.
            let u = (x as f64 + 0.5) / 32.0;
            let v = (y as f64 + 0.5) / 32.0;
            let perspective = 0.5 * u / (1.0 - 0.25 * u - 0.375 * v);
            let blue = ((0.25 + 0.5 * perspective) * 255.0).round() as usize;
            for (actual, expect) in gradient.into_iter().zip([unit(x), unit(y), blue, 10]) {
                assert!(
                    (actual as usize).abs_diff(expect) <= 1,
                    "gradient ({x},{y}) {gradient:?}"
                );
            }
            // Exclude the diagonal edge from the analytic oracle. Still
            // compare every covered and clear pixel to the reference draw.
            if x + y == 31 {
                continue;
            }
            let tri = images[0][i].to_le_bytes();
            if x >= 24 || y >= 24 || x + y < 31 {
                assert_eq!(tri, [0; 4], "triangle clear ({x},{y})");
            } else {
                let red = (47 - 2 * y) as u32;
                let blue = (47 - 2 * x) as u32;
                for (c, n) in [red, 32 - red - blue, blue, 32].into_iter().enumerate() {
                    assert!(
                        ((n * 255 + 16) / 32).abs_diff(u32::from(tri[c])) <= 1,
                        "triangle ({x},{y}) channel {c} {tri:?}"
                    );
                }
            }
        }
    }
    images
}

struct Run<'a> {
    exe: &'a Path,
    work: &'a store::Work,
    flip: bool,
    arguments: bool,
}

impl Run<'_> {
    fn store(&self, replay: bool) -> PathBuf {
        self.work.dir.join(format!(
            "{}-{}",
            if replay { "compiled" } else { "captured" },
            self.arguments
        ))
    }

    fn launch(&self, mode: &str) -> (Option<i32>, String, PathBuf) {
        let dir = self
            .work
            .dir
            .join(format!("{mode}-{}-{}", self.flip, self.arguments));
        std::fs::create_dir_all(dir.join("driver")).unwrap();
        let (status, log, _) = run_configured(
            self.exe,
            self.work.driver(mode == "cache-only"),
            &dir,
            true,
            Duration::from_secs(90),
            Some(ShaderRun {
                mode,
                argument_buffers: self.arguments,
                cache_only: mode == "cache-only",
            }),
            |cmd| {
                cmd.env(
                    "MVK_CONFIG_SHADER_CONVERSION_FLIP_VERTEX_Y",
                    if self.flip { "1" } else { "0" },
                )
                // Also exercise non-heap suballocation. With a placement
                // heap the Metal buffer starts at the Vulkan buffer itself.
                .env(
                    "MVK_CONFIG_USE_MTLHEAP",
                    if self.flip && mode != "cache-only" {
                        "1"
                    } else {
                        "0"
                    },
                )
                .env("HOME", &dir)
                .env("RUST_LOG_STYLE", "never")
                .env_remove("PORT_SHADER_TARGET")
                .env("MTL_DEBUG_LAYER", "1")
                .env("MTL_SHADER_VALIDATION", "1")
                .env("MTL_SHADER_VALIDATION_REPORT_TO_STDERR", "1")
                .env("MVK_CONFIG_LOG_LEVEL", "3")
                .env("MVK_CONFIG_PERFORMANCE_TRACKING", "1")
                .env("MVK_CONFIG_ACTIVITY_PERFORMANCE_LOGGING_STYLE", "2")
                .env("PORT_VULKAN_SHADER_STORE", self.store(mode == "cache-only"));
                if mode == "cache-only" {
                    // Ensure raw guest source and Apple build tools are
                    // unnecessary once the exact inventory is available.
                    cmd.env("PATH", self.work.dir.join("no-tools"))
                        .env("PORT_SHADER_TARGET", "macos-26.0")
                        .env("DEVELOPER_DIR", self.work.dir.join("no-xcode"));
                }
            },
        );
        std::fs::write(dir.join("combined.log"), &log).unwrap();
        (status, log, dir)
    }

    fn checked(&self, mode: &str, inputs: &[(&str, Vec<u32>)]) -> Vec<Vec<u32>> {
        let (status, log, dir) = self.launch(mode);
        let diag = diagnostic(&log);
        assert_eq!(status, Some(0), "{mode}\n{diag}");
        assert!(
            log.contains("Metal API Validation Enabled")
                && log.contains("Metal GPU Validation Enabled"),
            "{mode} missing Metal validation\n{diag}"
        );
        for error in [
            "failed assertion",
            "Execution of the command buffer was aborted",
            "GPU Address Fault",
            "Shader Validation Error",
            "GPU Validation Error",
            "FAIL:",
            "UNIMPLEMENTED",
            "[mvk-error]",
            "Metal API Validation Error",
            "[MTLDebug",
            "[MTLCommandBufferErrorDomain",
        ] {
            assert!(!log.contains(error), "{mode} {error}\n{diag}");
        }
        for marker in [
            "DIRECT_PROGRAMS_PASS",
            "DYNAMIC_IMAGE_PASS bytes=8192",
            "FORCES_PASS particles=8",
            "LENGTH 4 got=9,8,7,6",
            "PARTICLE_READBACK records=16 bytes=768",
        ] {
            assert!(log.contains(marker), "{mode} missing {marker}\n{diag}");
        }
        assert_compute(&log);
        let [converted, compiled, loaded, pipelines] = store::counters(mode, &log);
        assert!(pipelines > 0);
        let dumps = ["vs", "fs", "cs"].map(|s| driver_inputs(&dir, s));
        if mode == "direct-msl" {
            assert!(converted > 0 && loaded == 0);
            assert!(
                log.contains("passthrough index=")
                    && log.contains("DISABLE_OPTIMIZATION_FORWARDED")
            );
            assert!(log
                .lines()
                .any(|l| l.contains("batch_result=0 stage=Compute backend=msl")));
            assert!(!log.contains("stage=Vertex backend=msl"));
            assert!(!dumps[0].is_empty() && !dumps[1].is_empty());
        } else if mode == "off" {
            assert!(converted > 0);
            for (name, input) in inputs {
                let stage = if name.ends_with("_V") {
                    0
                } else if name.ends_with("_F") {
                    1
                } else {
                    2
                };
                assert!(
                    dumps[stage].contains(input),
                    "driver never converted {name}\n{diag}"
                );
            }
        } else {
            // Account separately for any command utility work measured by
            // the startup-only PE. The full guest adds four specializations
            // of the common compute fixture to the listed stage modules.
            let replay = mode == "cache-only";
            let (sources, binaries) = self.work.startup(replay);
            let stages = inputs.len() + 4;
            let expected = if replay {
                (0, sources, binaries + stages)
            } else {
                (0, sources + stages, binaries)
            };
            store::check_direct_dumps(&dir.join("driver"));
            assert_eq!((converted, compiled, loaded), expected, "{mode}\n{diag}");
            assert!(
                dumps.iter().all(Vec::is_empty),
                "{mode} unexpected driver conversion\n{diag}"
            );
            assert!(
                log.contains("DISABLE_OPTIMIZATION_REJECTED")
                    && !log.contains("passthrough index="),
                "{diag}"
            );
            let backend = if mode == "cache-only" {
                "metallib"
            } else {
                "msl"
            };
            for (name, input) in inputs {
                let bytes = input
                    .iter()
                    .flat_map(|w| w.to_le_bytes())
                    .collect::<Vec<_>>();
                let key = format!("input={:032x}", hash128(&bytes));
                assert!(
                    log.lines().any(|l| l.contains(&key)
                        && l.contains("batch_result=0")
                        && l.contains("metadata=1")
                        && l.contains(&format!("backend={backend}"))),
                    "{mode} missing {name}\n{diag}"
                );
            }
        }
        if mode == "cache-only" {
            Store::open(&self.store(true))
                .unwrap()
                .verify_links(log.as_bytes())
                .unwrap();
        }
        let images = pixels(&log, self.flip);
        let hashes = images
            .iter()
            .map(|im| {
                format!(
                    "{:032x}",
                    hash128(&im.iter().flat_map(|p| p.to_le_bytes()).collect::<Vec<_>>())
                )
            })
            .collect::<Vec<_>>();
        eprintln!("Vulkan PE {mode} flip={} argument_buffers={} frames={hashes:?}, 16 particles, 4 specialized dispatches, 5 array ranges",self.flip,self.arguments);
        images
    }
}

#[test]
fn external_whole_programs() {
    let Some(samples) = std::env::var_os("PORT_TEST_VULKAN_SAMPLES") else {
        eprintln!("skipping external_whole_programs, set PORT_TEST_VULKAN_SAMPLES");
        return;
    };
    let Some((zig, driver)) = require_e2e_prerequisites("external_whole_programs") else {
        return;
    };
    let metadata = has_metadata(&driver);
    let work = store::Work::with_driver("port-vulkan-direct", zig.clone(), driver);
    let root = &work.dir;
    let shaders = inputs(Path::new(&samples));
    validate(root, &shaders);
    let exe = compile_guest(
        &zig,
        root,
        Guest::Programs {
            inputs: &shaders,
            keep_set_bound: metadata,
        },
    );
    let mut run = Run {
        exe: &exe,
        work: &work,
        flip: true,
        arguments: false,
    };
    if !metadata {
        let (status, log, _) = run.launch("direct-msl-required");
        assert_ne!(status, Some(0));
        if let Some(reason) = unreviewed_version(&log) {
            eprintln!("skipping direct execution on unreviewed driver, {reason}");
            return;
        }
        assert!(
            log.contains("DIRECT_DRAW_REJECTED 0") && log.contains("metadata v1"),
            "{}",
            diagnostic(&log)
        );
        let reference = run.checked("off", &shaders);
        compare(run.checked("direct-msl", &shaders), &reference);
        eprintln!("stock driver refused whole direct graphics. Compatibility mode ran direct compute with graphics passthrough. Select the metadata v1 driver to exercise all-direct graphics.");
        return;
    }
    for args in [false, true] {
        run.arguments = args;
        run.flip = true;
        let reference = run.checked("off", &shaders);
        compare(run.checked("direct-msl-required", &shaders), &reference);
        compare(run.checked("capture", &shaders), &reference);

        let capture = Capture::open(&run.store(false)).unwrap();
        assert!(capture.unlinked().is_empty());
        let target = MetalTarget::macos(26, 0);
        let compiled = vulkan_store::rebuild(&capture, &run.store(true), target).unwrap();
        compiled.verify_capture(&capture).unwrap();
        eprintln!(
            "offline store {} complete groups",
            compiled.inventory().groups.len()
        );
        compare(run.checked("cache-only", &shaders), &reference);

        run.flip = false;
        let reversed = run.checked("off", &shaders);
        assert_ne!(reversed[0], reference[0]);
        compare(run.checked("direct-msl-required", &shaders), &reversed);
        // Orientation changes generated vertex code. A previous store
        // cannot supply this first pipeline, even though its layout matches.
        let (status, log, dir) = run.launch("cache-only");
        assert_ne!(status, Some(0));
        assert!(
            log.contains("DIRECT_DRAW_REJECTED 0")
                && log.contains("PORT_VK_SHADER rejected index=0")
                && !log.contains("PORT_VK_SHADER submitted"),
            "{}",
            diagnostic(&log)
        );
        for stage in ["vs", "fs", "cs"] {
            assert!(driver_inputs(&dir, stage).is_empty())
        }
    }
}
