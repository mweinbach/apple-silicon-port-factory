//! Hardware proof uses separate recorder, library consumer, and cache-only CLI
//! processes. This also isolates the runtime's one-shot configuration.
#![cfg(target_os = "macos")]

#[path = "gpu_dispatch/batch.rs"]
mod batch;
#[path = "gpu_dispatch/indexed.rs"]
mod indexed;
#[path = "gpu_dispatch/stencil.rs"]
mod stencil;
#[path = "gpu_dispatch/subset.rs"]
mod subset;
mod support;

use d3d12_replay::dispatch::*;
use dxil_metal::{
    dxbc::Container,
    hash::hash128,
    native::NativeBindings,
    native_dxil::{Binding as NativeLocation, ResourceKind},
    pso_manifest::{encode_recipe, PsoRecipe},
    ShaderProducer,
};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command, time::Duration};
use support::{dxil, signature, GUARD, TYPED_FIRST};

const VALIDATED_PSO: &str = "dispatch replay: verified Metal shader validation on compute pipeline";

#[test]
#[ignore = "requires Metal 4, Metal Shader Converter and the Xcode Metal tools"]
fn anisotropic_sampler_round_trip() {
    use support::anisotropy::Case;
    if let Ok(task) = std::env::var("D3D12_REPLAY_TEST_CASE") {
        let case = Case::from_name(task.split_once('/').unwrap().1);
        if task.starts_with("record/") {
            support::anisotropy::record(task.ends_with("/static"), case).unwrap();
            wait_for_capture(Duration::from_secs(30)).unwrap();
        } else {
            let s = Snapshot::load(Path::new("sample.pfd")).unwrap();
            check_file(Path::new("sample.pfd"), &s);
            support::anisotropy::verify(&s, case);
        }
        return;
    }
    for case in [
        "table",
        "static",
        "levels/table",
        "levels/static",
        "gradients/table",
        "gradients/static",
        "null/static",
        "half/table",
        "half/static",
    ] {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "aniso-{}-{}-{}",
            case.replace('/', "-"),
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.pfd");
        let checked_null = case == "null/static"
            && std::env::var("MTL_SHADER_VALIDATION").as_deref() == Ok("1");
        for action in ["record", "verify", "cached"] {
            let mut cmd = isolated(std::env::current_exe().unwrap(), &dir);
            cmd.args([
                "--ignored",
                "--exact",
                "anisotropic_sampler_round_trip",
                "--test-threads=1",
                "--nocapture",
            ])
            .current_dir(&dir)
            .env("D3D12_REPLAY_TEST_CASE", format!("{action}/{case}"));
            if action == "record" {
                cmd.env("PORT_D3D12_DISPATCH_CAPTURE", &file)
                    .env("PORT_D3D12_DISPATCH_INDEX", "0");
                if checked_null {
                    // The recording pipeline now really is instrumented too.
                    // A typed D3D null can fault in the original MSC shader
                    // before there is even a snapshot to replay. Pin that
                    // negative control independently of both replay paths.
                    let reference = cmd
                        .env("MTL_SHADER_VALIDATION_ABORT_ON_FAULT", "1")
                        .env("MTL_SHADER_VALIDATION_REPORT_TO_STDERR", "1")
                        .output()
                        .unwrap();
                    let log = String::from_utf8_lossy(&reference.stderr);
                    if reference.status.success() {
                        assert!(!log.contains("Invalid Metal usage"), "{log}");
                        assert!(file.is_file(), "{log}");
                        continue;
                    }
                    assert!(reference.status.code().is_none(), "{log}");
                    assert!(log.contains("Invalid Metal usage: Null texture access"), "{log}");
                    assert!(log.contains("pipeline: \"anisotropic capture\""), "{log}");
                    assert!(!file.exists(), "{log}");
                    eprintln!("MSC null capture failed shader validation\n{log}");
                    // Record the ordinary reference bytes in a fresh process.
                    // Both native runs and the separate faulting reference
                    // replay below still require instrumented pipelines.
                    cmd.env("MTL_SHADER_VALIDATION", "0");
                }
            } else if action == "cached" {
                let home = dir.join("empty-home");
                fs::create_dir_all(&home).unwrap();
                // Even with a strict process policy, reference and native
                // replay must each restore their own sampler layout.
                cmd.env("HOME", &home)
                    .env("PORT_SHADER_COMPILER", "native")
                    .env("PORT_SHADER_BACKEND", "cache-only")
                    .env("PORT_SHADER_CACHE", home.join("shaders"))
                    .env("PORT_SHADER_CACHE_FALLBACK", dir.join("shaders"))
                    .env("METAL_IRCONVERTER_DYLIB", home.join("missing.dylib"))
                    .env("PATH", &home);
            }
            let result = checked(&mut cmd);
            if checked_null && action != "record" {
                assert_eq!(result.matches(VALIDATED_PSO).count(), 1, "{result}");
                assert!(!result.contains("Invalid Metal usage"), "{result}");
            }
            eprintln!("{result}");
        }
        if checked_null {
            // Run just the original library in a separate process. MSC can
            // issue a Metal sample on the typed D3D null. Report this as a
            // reference fault, never as a validated byte match. A converter
            // with a null guard must instead pass the full strict comparison.
            let reference = cli(&dir, &file)
                .env("MTL_SHADER_VALIDATION_ABORT_ON_FAULT", "1")
                .env("MTL_SHADER_VALIDATION_REPORT_TO_STDERR", "1")
                .arg("--json")
                .output()
                .unwrap();
            let log = String::from_utf8_lossy(&reference.stderr);
            assert_eq!(log.matches(VALIDATED_PSO).count(), 1, "{log}");
            if !reference.status.success() {
                assert!(reference.status.code().is_none(), "{log}");
                assert!(log.contains("Invalid Metal usage: Null texture access"), "{log}");
                assert!(reference.stdout.is_empty(), "{log}");
                eprintln!("Recorded null sample failed shader validation\n{log}");
                fs::remove_dir_all(dir).unwrap();
                continue;
            }
            assert!(!log.contains("Invalid Metal usage"), "{log}");
            let doc: serde_json::Value = serde_json::from_slice(&reference.stdout).unwrap();
            assert_eq!(doc["status"], "match");
            assert_eq!(doc["recorded"]["matched"], true);
        }
        // Keep the CLI's exact mismatch even when the independent source
        // check requires a different value from this version of MSC.
        let same = Case::from_name(case).matches_capture(&Snapshot::load(&file).unwrap());
        let report = cli(&dir, &file)
            .arg("--native")
            .env("PORT_SHADER_CACHE_FALLBACK", dir.join("shaders"))
            .env("PATH", dir.join("empty-home"))
            .output()
            .unwrap();
        let cached = String::from_utf8_lossy(&report.stdout);
        eprintln!("{case} {cached}{}", String::from_utf8_lossy(&report.stderr));
        assert_eq!(report.status.code(), Some(if same { 0 } else { 1 }));
        assert!(cached.contains("producer=native-dxil"), "{cached}");
        let results = cached
            .lines()
            .filter(|l| matches!(*l, "MATCH" | "MISMATCH"))
            .collect::<Vec<_>>();
        assert_eq!(results, ["MATCH", if same { "MATCH" } else { "MISMATCH" }]);
        if case == "null/static" || !same {
            // Feed a valid file with a different expected postimage. The
            // reference mismatch must survive a second failure or a native
            // match. Neither comparison may inherit the other's output.
            let mut changed = Snapshot::load(&file).unwrap();
            let output = changed.resources.iter_mut().find(|r| r.desc.is_buffer()).unwrap();
            output.after = Case::from_name(case).expected();
            if same {
                output.after[0] ^= 1;
            }
            let altered = dir.join("changed.pfd");
            changed.write_new(&altered).unwrap();
            let result = cli(&dir, &altered)
                .arg("--native")
                .env("PORT_SHADER_CACHE_FALLBACK", dir.join("shaders"))
                .env("PATH", dir.join("empty-home"))
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&result.stderr);
            assert_eq!(result.status.code(), Some(1), "{stderr}");
            assert!(stderr.contains("recorded library readback mismatch"), "{stderr}");
            let report = json_report(
                cli(&dir, &altered)
                    .arg("--native")
                    .env("PORT_SHADER_CACHE_FALLBACK", dir.join("shaders"))
                    .env("PATH", dir.join("empty-home")),
                "mismatch",
            );
            assert_eq!(report["recorded"]["matched"], false);
            assert_eq!(report["candidate"]["matched"], !same);
            if same {
                assert_eq!(report["recorded"]["total_mismatches"], 1);
                let first = report["recorded"]["resources"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find_map(|r| r["first"].as_object())
                    .unwrap();
                assert_eq!(first["offset"], 0);
                assert_eq!(
                    first["expected"].as_u64().unwrap() ^ first["actual"].as_u64().unwrap(),
                    1
                );
            }
            let stdout = String::from_utf8_lossy(&result.stdout);
            let comparisons: Vec<_> =
                stdout.lines().filter(|l| matches!(*l, "MATCH" | "MISMATCH")).collect();
            assert_eq!(comparisons, ["MISMATCH", if same { "MISMATCH" } else { "MATCH" }]);
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
#[ignore = "requires Metal 4 and the reference converter"]
fn counter_round_trip() {
    if let Ok(action) = std::env::var("D3D12_REPLAY_TEST_CASE") {
        let file = std::env::current_dir().unwrap().join("counter.pfd");
        match action.as_str() {
            "record/counter" => {
                support::counter::record().unwrap();
                assert_eq!(wait_for_capture(Duration::from_secs(30)).unwrap(), file);
            }
            "verify/counter" => {
                let s = Snapshot::load(&file).unwrap();
                check_file(&file, &s);
                support::counter::verify(&s);
            }
            _ => unreachable!(),
        }
        return;
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "counter-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    for action in ["record", "verify"] {
        let mut cmd = isolated(std::env::current_exe().unwrap(), &dir);
        cmd.args(["--ignored", "--exact", "counter_round_trip", "--test-threads=1", "--nocapture"])
            .current_dir(&dir)
            .env("D3D12_REPLAY_TEST_CASE", format!("{action}/counter"));
        if action == "record" {
            cmd.env("PORT_D3D12_DISPATCH_CAPTURE", dir.join("counter.pfd"))
                .env("PORT_D3D12_DISPATCH_INDEX", "1");
            if let Some(manifest) = std::env::var_os("PORT_NATIVE_DXIL_MANIFEST") {
                cmd.env("PORT_NATIVE_DXIL_MANIFEST", std::env::current_dir().unwrap().join(manifest));
            }
        }
        eprintln!("{}", checked(&mut cmd));
    }
    // A separate process gets just the disk entries, with neither a
    // converter library nor a Metal compiler available.
    let cached = checked(
        cli(&dir, &dir.join("counter.pfd"))
            .arg("--native")
            .env("PORT_SHADER_CACHE_FALLBACK", dir.join("shaders"))
            .env("PATH", dir.join("empty-home")),
    );
    assert!(cached.contains("producer=native-dxil"), "{cached}");
    assert_eq!(cached.matches("MATCH\n").count(), 2, "{cached}");
    fs::remove_dir_all(dir).unwrap();
}

fn recipe(stat: bool, views: bool) -> u128 {
    hash128(&encode_recipe(&PsoRecipe::Compute {
        rs_hash: hash128(&signature(stat, views).to_rts0()),
        cs_hash: hash128(&dxil(views)),
        pin_tg: true,
        immut_opt: true,
    }))
}

#[test]
fn declaration_plan_uses_spaces_ranges_and_static_order() {
    let mut rs = signature(false, true);
    rs.flags |= 0xc00; // Permission alone does not access either heap.
    let slots = binding_plan(&dxil(true), &rs.to_rts0()).unwrap();
    assert_eq!(slots.len(), 5);
    let at = |class, space, register| {
        slots.iter().find(|s| (s.class, s.space, s.register) == (class, space, register)).unwrap().source
    };
    assert_eq!(at(Class::Cbv, 1, 2), Source::Constants(0));
    assert_eq!(at(Class::Srv, 0, 1), Source::Table { parameter: 1, offset: 2 });
    assert_eq!(at(Class::Uav, 0, 0), Source::Table { parameter: 1, offset: 5 });
    assert_eq!(at(Class::Uav, 0, 1), Source::Table { parameter: 1, offset: 6 });
    let slots = binding_plan(&dxil(false), &signature(true, false).to_rts0()).unwrap();
    for s in slots.iter().filter(|s| s.class == Class::Sampler) {
        assert_eq!(s.source, Source::StaticSampler(1 - s.register as usize));
    }
}

#[test]
fn rejects_unknown_ambiguous_unbounded_and_direct_bindings() {
    let mut rs = signature(false, true);
    let rts = rs.to_rts0();
    rs.parameters.push(rs.parameters[0].clone());
    assert!(binding_plan(&dxil(true), &rs.to_rts0()).unwrap_err().contains("ambiguous"));
    rs.parameters.clear();
    assert!(binding_plan(&dxil(true), &rs.to_rts0()).unwrap_err().contains("no root mapping"));
    assert!(binding_plan(&[], &rts).is_err());
    let mut bytes = dxil(true);
    let part = |bytes: &[u8], tag| {
        Container::parse(bytes).unwrap().part(tag).unwrap().as_ptr() as usize - bytes.as_ptr() as usize
    };
    let flags = part(&bytes, *b"SFI0");
    for bit in [25, 26] {
        bytes[flags..flags + 8].copy_from_slice(&(1u64 << bit).to_le_bytes());
        assert!(binding_plan(&bytes, &rts).unwrap_err().contains("heap indexing"));
    }
    bytes[flags..flags + 8].fill(0);
    let p = part(&bytes, *b"PSV0");
    let first = p + 4 + u32::from_le_bytes(bytes[p..p + 4].try_into().unwrap()) as usize + 8;
    bytes[first + 12..first + 16].fill(0xff);
    assert!(binding_plan(&bytes, &rts).unwrap_err().contains("unbounded"));
    bytes[p - 8..p - 4].copy_from_slice(b"NONE");
    assert!(binding_plan(&bytes, &rts).unwrap_err().contains("PSV0"));
}

fn checked(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    let msg = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{cmd:?}\n{msg}");
    msg
}

fn build_msl(dir: &Path) {
    let air = dir.join("samplers.air");
    checked(
        Command::new("xcrun")
            .args(["-sdk", "macosx", "metal", "-std=metal4.0", "-fno-fast-math", "-c"])
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/samplers.metal"))
            .arg("-o")
            .arg(&air),
    );
    checked(
        Command::new("xcrun")
            .args(["-sdk", "macosx", "metallib"])
            .arg(air)
            .arg("-o")
            .arg(dir.join("samplers.metallib")),
    );
}

fn isolated(exe: impl AsRef<Path>, dir: &Path) -> Command {
    let mut cmd = Command::new(exe.as_ref());
    cmd.env("MTL_DEBUG_LAYER", "1")
        .env("PORT_SHADER_CACHE", dir.join("shaders"))
        .env("PORT_PSO_CACHE", dir.join("pso"))
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_PSO_MANIFEST", "0")
        .env("PORT_SHADER_MANIFEST", "0")
        .env("AW2_CS_PSO_TG", "1")
        .env("AW2_SHADER_IMMUTABLE_OPT", "1")
        .env_remove("PORT_SHADER_COMPILER")
        .env_remove("PORT_SHADER_FINGERPRINT")
        .env("PORT_SHADER_BACKEND", "inprocess")
        .env_remove("PORT_D3D12_DISPATCH_CAPTURE")
        .env_remove("PORT_D3D12_DISPATCH_TRIGGER")
        .env_remove("PORT_D3D12_DISPATCH_TEXTURE_SUBSET")
        .env_remove("PORT_D3D12_DISPATCH_RECIPE")
        .env_remove("PORT_D3D12_DISPATCH_GROUPS")
        .env_remove("PORT_D3D12_DISPATCH_INDEX");
    cmd
}

fn cli(dir: &Path, file: &Path) -> Command {
    let home = dir.join("empty-home");
    fs::create_dir_all(&home).unwrap();
    let mut cmd = isolated(env!("CARGO_BIN_EXE_d3d12-replay"), &home);
    cmd.env("HOME", &home)
        .env("PORT_SHADER_BACKEND", "cache-only")
        .env("METAL_IRCONVERTER_DYLIB", home.join("missing.dylib"))
        .arg("--dispatch")
        .arg(file);
    cmd
}

fn json_report(cmd: &mut Command, status: &str) -> serde_json::Value {
    let out = cmd.arg("--json").output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(status != "match")),
        "{stderr}"
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}\n{stderr}", String::from_utf8_lossy(&out.stdout)));
    assert_eq!(report["schema"], "dispatch-comparison.v1");
    assert_eq!(report["status"], status, "{report}");
    assert_eq!(report["error"].is_string(), status == "error");
    report
}

#[test]
fn dispatch_json_distinguishes_invalid_input_from_invalid_arguments() {
    // An empty input fails before device creation. Exercise the public CLI
    // even on hosts without a GPU, a converter or the Metal tools.
    let dispatch = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_d3d12-replay"));
        cmd.args(["--dispatch", "/dev/null"]);
        cmd
    };
    for (args, mode) in [
        (&[][..], "recorded"),
        (&["--native"], "native"),
        (&["--native-unoptimized"], "native-unoptimized"),
        (&["--linear-msc"], "linear-msc"),
        (&["--root-msc"], "root-msc"),
        (&["--entry", "main", "--metallib", "/dev/null"], "metallib"),
    ] {
        let report = json_report(dispatch().args(args), "error");
        assert_eq!(report["mode"], mode);
        assert!(report["capture"].is_null());
        assert!(report["recorded"].is_null());
        assert!(report["candidate"].is_null());
        assert!(report["error"].as_str().unwrap().contains("/dev/null"));
    }
    let out = dispatch().args(["--inspect", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let inventory: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(inventory["schema"], "dispatch-inspection.v1");
    assert_eq!(inventory["executed"], false);
    assert_eq!(inventory["status"], "error");
    assert!(inventory["capture"].is_null());
    for args in [
        &["--inspect", "--root-msc"][..],
        &["--root-msc", "--repeat", "2"],
        &["--json"],
        &["--native", "--linear-msc"],
        &["--linear-msc", "--root-msc"],
        &["--native", "--native-unoptimized"],
        &["--native-unoptimized", "--native-unoptimized"],
        &["--entry", "main"],
        &["--native", "--metallib", "/dev/null", "--entry", "main"],
    ] {
        let out = dispatch().arg("--json").args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert!(!out.stderr.is_empty());
    }
}

fn record(case: &str, file: &Path) {
    if case == "views" {
        // Only the next dispatch has the expected constants. The recorder
        // must retain all views registered before the trigger appeared.
        support::record_with_trigger(case, || {
            fs::File::create_new(file.with_file_name("start-views")).unwrap();
        })
        .unwrap();
    } else {
        let fixture = match case {
            "disabled-offset" => "views-offset",
            "invalid-grid" => "table",
            _ => case,
        };
        support::record(fixture).unwrap();
    }
    let result = wait_for_capture(Duration::from_secs(30));
    let rejection = match case {
        "disabled" | "disabled-offset" => Some("disabled"),
        "invalid-grid" => Some("PORT_D3D12_DISPATCH_GROUPS"),
        "native-live" => Some("reference capture needs"),
        "mutate" | "late-array" => Some("changed between recording"),
        "late-origin" | "raw-origin" => Some("D3D description changed between recording and submission"),
        "release" | "deferred-release" => Some("released before submission"),
        "discard" => Some("discarded"),
        "missing" => Some("unidentified or null GPU address"),
        _ => None,
    };
    if let Some(reason) = rejection {
        let e = result.unwrap_err();
        assert!(e.contains(reason), "{e}");
        assert!(!file.exists());
    } else {
        assert_eq!(result.unwrap(), file);
    }
}

fn check_file(file: &Path, s: &Snapshot) {
    assert_eq!(fs::metadata(file).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(s.write_new(file).is_err());
    let mut bytes = fs::read(file).unwrap();
    assert_eq!(bytes, s.encode().unwrap());
    assert_eq!(Snapshot::decode(&bytes).unwrap(), *s);
    assert!(Snapshot::decode(&bytes[..bytes.len() - 1]).is_err());
    bytes[32] ^= 1;
    assert!(Snapshot::decode(&bytes).unwrap_err().contains("checksum"));
    let mut bad = s.clone();
    bad.resources[0].after.pop();
    assert!(bad.validate().is_err());
    let mut bad = s.clone();
    bad.bindings.pop();
    assert!(bad.encode().is_err());
    let mut bad = s.clone();
    bad.identity.recipe ^= 1;
    assert!(bad.validate().unwrap_err().contains("recipe"));
    assert!(compare(s, &[]).is_err());
}

fn check_views(s: &Snapshot, first: u32) {
    assert_eq!(s.groups, [2, 1, 1]);
    assert_eq!(s.kernel.threads, [4, 1, 1]);
    assert_eq!(s.resources.len(), 4);
    assert_eq!(&s.root[..12], &[11, 0, 0, 0, 7, 0, 0, 0, 0x41, 0, 0, 0]);
    assert!(s.root[12..].iter().all(|&b| b == 0));
    let find = |index| {
        s.bindings
            .iter()
            .find_map(|b| match b {
                Binding::Table { index: i, descriptor } if *i == index => Some(descriptor),
                _ => None,
            })
            .unwrap()
    };
    let Descriptor::Buffer { resource: raw, offset: 16, origin: Some(ViewDesc::Explicit(words)), .. } =
        *find(3)
    else {
        panic!("missing raw view")
    };
    assert_eq!(words, [39, 1, 0x1688, 0, 4, 0, 7, 0, 1, 0]);
    let Descriptor::Buffer { resource: typed, offset, texture, metadata, .. } = *find(4) else {
        panic!("missing typed view")
    };
    assert_eq!((typed, offset), (raw, 4 * u64::from(first)));
    if let Some(t) = texture {
        assert_eq!((t.resource, t.view.offset, t.view.elements), (raw, offset, 7));
        assert_eq!(metadata, dxil_metal::runtime::buffer_metadata(28, 0, true));
    } else {
        use dxil_metal::runtime::{buffer_metadata_sw, SwTypedFormat};
        assert_eq!(metadata, buffer_metadata_sw(28, SwTypedFormat::R32Uint, 0x688));
    }
    let Descriptor::Texture { resource: image, view, .. } = *find(7) else { panic!("missing texture") };
    assert_eq!(view.mips, (1, 1));
    let Descriptor::Buffer { resource: output, offset: 32, texture: Some(counter), .. } = *find(8) else {
        panic!("missing UAV")
    };
    let src = &s.resources[raw as usize];
    assert_eq!(src.before, (0u32..128).flat_map(u32::to_le_bytes).collect::<Vec<_>>());
    assert_eq!(src.before, src.after);
    let image = &s.resources[image as usize];
    let output = &s.resources[output as usize];
    let counter = &s.resources[counter.resource as usize];
    let (a, b) = (output.placement.unwrap(), counter.placement.unwrap());
    assert_eq!((a.heap, a.start, b.start), (b.heap, 65536, 131072));
    assert!(a.end <= b.start);
    let mut bad = s.clone();
    bad.resources.iter_mut().find(|r| r.placement == Some(b)).unwrap().placement =
        Some(Placement { start: a.start, ..b });
    assert!(bad.validate().unwrap_err().contains("overlapping"));
    let mut expected = vec![0xab; GUARD * 2 + 512];
    assert_eq!(output.before, expected);
    for (bias, count, texture, counter) in
        [(5, 7u32, &image.before, &counter.before), (11, 14, &image.after, &counter.after)]
    {
        // Complete mip 0 followed by the 9x3 mip 1, with no staging row padding.
        let mut pixels = vec![0x39; 4 * (19 * 7 + 9 * 3)];
        for i in 0..7 {
            let value = support::view_value(i, first, bias);
            let off = 4 * (19 * 7 + 9 + i);
            pixels[off..off + 4].copy_from_slice(&value.to_le_bytes());
            expected[GUARD + 4 * i..GUARD + 4 * i + 4].copy_from_slice(&(value + 1).to_le_bytes());
        }
        assert_eq!(*texture, pixels);
        assert_eq!(counter.len(), 4096);
        assert_eq!(&counter[..4], &count.to_le_bytes());
        assert!(counter[4..].iter().all(|&b| b == 0));
    }
    assert_eq!(output.after, expected);
}

fn check_samplers(dir: &Path, file: &Path, s: &Snapshot, stat: bool) {
    let output = s
        .bindings
        .iter()
        .find_map(|b| match b {
            Binding::Root { resource, offset: 32 } => Some(*resource as usize),
            _ => None,
        })
        .unwrap();
    assert_eq!(s.resources[output].before, vec![0xab; GUARD * 2 + 512]);
    assert_eq!(s.resources[output].after, support::sampler_answer(false));
    let mut bad = s.clone();
    bad.root[0] = 1;
    assert!(bad.validate().unwrap_err().contains("unrelocated"));
    let runner = Runner::new(s).unwrap();
    let native = runner.compile_native().unwrap();
    assert_eq!(native.producer, ShaderProducer::NativeDxil);
    let cached = dxil_metal::cache::run_cache_only(|| runner.compile_native()).unwrap();
    assert_eq!(cached.key, native.key);
    assert_eq!(cached.metallib, native.metallib);
    // Exact Metal state is sufficient for reference replay. A native
    // candidate also needs the D3D facts used by live queue admission.
    let mut missing_origin = s.clone();
    for b in &mut missing_origin.bindings {
        if let Binding::Table { descriptor: Descriptor::Texture { origin, .. }, .. } = b {
            assert!(matches!(origin, Some(ViewDesc::Explicit(_))));
            *origin = None;
        }
    }
    let old = Snapshot::decode(&missing_origin.encode().unwrap()).unwrap();
    let legacy = Runner::new(&old).unwrap();
    assert!(legacy.reference().unwrap().passed());
    assert!(legacy.run_native(&native).unwrap_err().contains("original D3D view"));
    assert!(Kernel::from_compiled(&native, (0, 0)).is_err());
    assert!(runner.run_native(&native).unwrap().passed());
    for offset in [33, s.resources[output].desc.Width - 4] {
        let mut short = s.clone();
        for b in &mut short.bindings {
            if let Binding::Root { offset: base, .. } = b {
                *base = offset;
            }
        }
        let err = Runner::new(&short).unwrap().run_native(&native).unwrap_err();
        assert!(err.contains("command buffer 0") && err.contains("native"), "{err}");
    }
    // The new process has the exact native cache, no MSC, and no build tools on PATH.
    let cached = checked(
        cli(dir, file)
            .arg("--native")
            .env("PORT_SHADER_CACHE_FALLBACK", dir.join("shaders"))
            .env("PATH", dir.join("empty-home")),
    );
    assert!(cached.contains("producer=native-dxil"));
    assert_eq!(cached.matches("MATCH\n").count(), 2);
    let mut missing = (*native).clone();
    missing.native_bindings = None;
    assert!(runner.run_native(&missing).unwrap_err().contains("persisted binding"));
    for problem in ["incomplete", "heap", "unbounded", "stale links", "format", "atomic"] {
        let mut invalid = (*native).clone();
        let Some(NativeBindings::Dxil(access)) = &mut invalid.native_bindings else { unreachable!() };
        let i = access.iter().position(|a| a.class == Class::Srv).unwrap();
        let reason = match problem {
            "incomplete" => {
                access.remove(i);
                "incomplete native"
            }
            "heap" => {
                access[i].binding = NativeLocation::Heap { index: 0 };
                "unsupported native"
            }
            "unbounded" => {
                access[i].count = None;
                "unbounded"
            }
            "stale links" => {
                access[i].kind = ResourceKind::Texture2d { component: 5 };
                "incomplete packed filter image links"
            }
            "format" => {
                // An integer image has no float sampling proofs. Keep the plan
                // consistent so the original view reaches the format check.
                access[i].kind = ResourceKind::Texture2d { component: 5 };
                access[i].packed_samplers = None;
                access[i].float16_filter = false;
                access[i].fractional_lod = false;
                access[i].heap_lod_samplers = Box::default();
                "incompatible"
            }
            "atomic" => {
                access[i].atomic = true;
                "unsupported native"
            }
            _ => unreachable!(),
        };
        let err = runner.run_native(&invalid).unwrap_err();
        assert!(err.contains(reason), "{problem}: {err}");
    }
    let lib = dir.join("samplers.metallib");
    let (good, wrong) = if stat { ("static_order", "table_order") } else { ("table_order", "static_order") };
    let mut candidate = Kernel::new(fs::read(&lib).unwrap(), good, [16, 1, 1]);
    assert!(runner.run(&candidate, Layout::Compatible).unwrap().passed());
    candidate.entry = wrong.into();
    let actual = runner.readback(&candidate, Layout::Compatible).unwrap();
    assert_eq!(actual[output], support::sampler_answer(true));
    let count = actual[output]
        .chunks_exact(16)
        .zip(s.resources[output].after.chunks_exact(16))
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!(count, 16);
    let diff = compare(s, &actual).unwrap();
    assert!(!diff.passed());
    assert!(diff.resources[output].first.is_some());
    let out = cli(dir, file).arg("--metallib").arg(&lib).args(["--entry", wrong]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stdout).contains("MISMATCH"));
    let success = checked(cli(dir, file).arg("--metallib").arg(&lib).args(["--entry", good]));
    assert_eq!(success.matches("MATCH\n").count(), 2);
    let missing = cli(dir, file).arg("--metallib").arg(&lib).args(["--entry", "absent"]).output().unwrap();
    assert_eq!(missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("missing Metal entry"));
    candidate.entry = "specialized_order".into();
    assert!(runner.run(&candidate, Layout::Compatible).unwrap_err().contains("function constant"));
    candidate
        .constants
        .push(FunctionConstant { name: "mirror_index".into(), ty: objc2_metal::MTLDataType::UInt.0 as u32 });
    // The same zero-default constant selects mirror first, correct only for the dynamic table.
    assert_eq!(runner.run(&candidate, Layout::Compatible).unwrap().passed(), !stat);
    candidate.constants[0].ty = objc2_metal::MTLDataType::Float.0 as u32;
    assert!(runner.run(&candidate, Layout::Compatible).unwrap_err().contains("mistyped"));

    if !stat {
        // Metal may intern this mismatched comparison sampler with the
        // original state. A rejected replay must not spoil the next run.
        let mut bad = s.clone();
        let second =
            bad.slots().unwrap().iter().position(|p| p.class == Class::Sampler && p.register == 1).unwrap();
        let Binding::Table { descriptor: Descriptor::Sampler(words), .. } = &mut bad.bindings[second] else {
            unreachable!()
        };
        words[0] |= 0x80;
        let err = Runner::new(&bad).unwrap().run_native(&native).unwrap_err();
        assert!(err.contains("register: 1") && err.contains("sampler filter or bias disagrees"), "{err}");
        assert!(runner.run_native(&native).unwrap().passed());

        // A second negative control changes the two actual sampler values,
        // keeping the recorded library, output oracle and table indices fixed.
        let mut reversed = s.clone();
        let mut samplers = reversed.bindings.iter_mut().filter_map(|b| match b {
            Binding::Table { descriptor: Descriptor::Sampler(words), .. } => Some(words),
            _ => None,
        });
        std::mem::swap(samplers.next().unwrap(), samplers.next().unwrap());
        let wrong = Runner::new(&reversed).unwrap();
        assert!(!wrong.reference().unwrap().passed());
        assert!(!wrong.linear_msc().unwrap().passed());
        assert!(!wrong.run_native(&native).unwrap().passed());
    }
    assert!(runner.reference().unwrap().passed());
}

fn check_atomic_words(s: &Snapshot, native: &dxil_metal::CompiledShader) {
    use dxil_metal::runtime;
    use objc2_metal::MTLPixelFormat;
    use support::atomic_words::{expected, FIRST};

    assert_eq!(s.resources.len(), 2);
    let mut wrong_sign = s.clone();
    for (slot, binding) in s.slots().unwrap().iter().zip(&mut wrong_sign.bindings) {
        let Binding::Table {
            descriptor:
                Descriptor::Buffer {
                    resource,
                    offset,
                    metadata,
                    texture,
                    origin: Some(ViewDesc::Explicit(words)),
                },
            ..
        } = binding
        else {
            panic!("expected a typed UAV")
        };
        let i = slot.register as usize;
        assert_eq!(*offset, 4 * u64::from(FIRST[i]));
        assert_eq!(words[0], 42 + i as u32);
        let image = &s.resources[*resource as usize];
        assert_eq!(image.before, expected(i, 1));
        assert_eq!(image.after, expected(i, 2));
        if i == 0 {
            // Build a consistent signed view of the same bytes. The original
            // unsigned atomic must be rejected by the shared queue contract.
            words[0] = 43;
            if let Some(t) = texture {
                assert_eq!(*metadata, runtime::buffer_metadata_word_uav(32, false));
                t.view.format = MTLPixelFormat::R32Sint.0;
                *metadata = runtime::buffer_metadata_word_uav(32, true);
            } else {
                *metadata = runtime::buffer_metadata_sw(
                    32,
                    runtime::SwTypedFormat::R32Sint,
                    runtime::DEFAULT_SWIZZLE,
                );
            }
        }
    }
    let e = Runner::new(&wrong_sign).unwrap().run_native(native).unwrap_err();
    assert!(e.contains("command buffer 0") && e.contains("R32_UINT/SINT"), "{e}");
}

fn verify(case: &str, file: &Path) {
    let dir = file.parent().unwrap();
    let s = Snapshot::load(file).unwrap();
    let views = matches!(case, "views" | "views-offset");
    let stat = case == "static";
    assert_eq!(s.identity.dispatch_index, if views { 0 } else { 1 });
    if let Some(depth_case) = support::depth::Case::named(case) {
        assert_eq!(s.dxil, support::depth::shader(depth_case));
        assert_eq!(s.root_signature, support::depth::root(depth_case).to_rts0());
        assert_eq!(s.resources.len(), 2);
        let depth = s.resources.iter().find(|r| !r.desc.is_buffer()).unwrap();
        let output = s.resources.iter().find(|r| r.desc.is_buffer()).unwrap();
        assert_eq!(depth.before, support::depth::data(depth_case).1);
        assert_eq!(depth.after, depth.before);
        assert_eq!(output.before, vec![0x53; output.after.len()]);
        assert_eq!(output.after, support::depth::expected(depth_case));
    } else if case == "volume" {
        assert_eq!(s.resources.len(), 3);
        let bc = &s.resources[0];
        assert_eq!(bc.before, [&[0x39; 8][..], &support::volume::BLOCK].concat());
        assert_eq!(bc.before, bc.after);
        let faces = &s.resources[1];
        assert_eq!(faces.before, (1..=12).flat_map(|i| (i as f32).to_le_bytes()).collect::<Vec<_>>());
        assert_eq!(faces.after, faces.before);
        let volume = &s.resources[2];
        for (passes, bytes) in [(1, &volume.before), (2, &volume.after)] {
            let mut expected = vec![0x39; 5 * 5 * 5 * 4];
            for i in 0..8 {
                expected.extend(support::volume::value(i, passes));
            }
            expected.extend([0x39; 4]);
            assert_eq!(*bytes, expected);
        }
    } else if case == "words" {
        assert_eq!(s.dxil, support::atomic_words::shader());
        assert_eq!(s.root_signature, support::atomic_words::root().to_rts0());
    } else if case == "arrays" {
        assert_eq!(s.dxil, support::arrays::shader());
        assert_eq!(s.root_signature, support::arrays::root().to_rts0());
    } else {
        assert_eq!(s.identity.recipe, recipe(stat, views));
        assert_eq!(s.dxil, dxil(views));
    }
    check_file(file, &s);
    assert!(checked(cli(dir, file).arg("--inspect")).contains("recipe="));
    assert!(checked(&mut cli(dir, file)).contains("MATCH\n"));
    if case == "views" {
        assert!(s.identity.immutable);
        // Check both the recorded pipeline and the native pipeline. The
        // immutable capture used to suppress both, even with Metal's startup
        // banner present. Use a fresh process for each device configuration.
        for enabled in [false, true] {
            let out = cli(dir, file)
                .env("PORT_SHADER_CACHE", dir.join("validation-shaders"))
                .env("PORT_SHADER_BACKEND", "inprocess")
                .env("MTL_SHADER_VALIDATION", if enabled { "1" } else { "0" })
                .env("MTL_SHADER_VALIDATION_ABORT_ON_FAULT", "1")
                .args(["--native", "--json"])
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{stderr}");
            let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(doc["recorded"]["matched"], true);
            assert_eq!(doc["candidate"]["matched"], true);
            assert!(doc["candidate"]["changed_in_capture"].as_u64().unwrap() > 0);
            assert_eq!(
                stderr.matches(VALIDATED_PSO).count(),
                if enabled { 2 } else { 0 },
                "{stderr}"
            );
        }
    }
    // A cache-only linear miss must not substitute the recorded shader.
    let miss = cli(dir, file).arg("--linear-msc").output().unwrap();
    assert!(!miss.status.success());
    assert!(String::from_utf8_lossy(&miss.stderr).contains("compiling linear control"));
    let miss = json_report(cli(dir, file).arg("--root-msc"), "error");
    assert!(miss["error"].as_str().unwrap().contains("compiling root control"));
    assert!(miss["candidate_artifact"].is_null());
    let miss = cli(dir, file).arg("--native").output().unwrap();
    assert_eq!(miss.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&miss.stderr).contains("compiling strict native candidate"));
    if case == "views" {
        let report = json_report(cli(dir, file).arg("--native"), "error");
        assert_eq!(
            report["capture"]["recipe"],
            format!("{:032x}", s.identity.recipe)
        );
        assert_eq!(report["capture"]["groups"], serde_json::json!(s.groups));
        assert_eq!(report["recorded_skipped"], false);
        assert_eq!(report["recorded"]["matched"], true);
        assert!(report["recorded"]["changed_in_capture"].as_u64().unwrap() > 0);
        assert!(report["candidate"].is_null());
        assert!(report["candidate_artifact"].is_null());
        assert!(report["error"]
            .as_str()
            .unwrap()
            .contains("compiling strict native candidate"));
    }
    let r = Runner::new(&s).unwrap();
    let reference = r.reference().unwrap();
    assert!(reference.passed(), "{reference}");
    assert!(reference.resources.iter().any(|r| r.changed_in_capture > 0));
    let mut unchanged = s.clone();
    for r in &mut unchanged.resources {
        r.after.clone_from(&r.before);
    }
    let before: Vec<_> = unchanged.resources.iter().map(|r| r.before.clone()).collect();
    let trivial = compare(&unchanged, &before).unwrap();
    assert!(trivial.passed() && trivial.to_string().contains("no bytes changed"));
    assert!(trivial.resources.iter().all(|r| r.capture_extent.is_none() && r.mismatch_extent.is_none()));
    let mut altered = before.clone();
    let index = altered.iter().position(|v| v.len() >= 5).unwrap();
    for offset in [1, 2, 4] {
        altered[index][offset] ^= 1;
    }
    let diff = compare(&unchanged, &altered).unwrap();
    assert!(!diff.passed());
    let row = &diff.resources[index];
    assert_eq!(row.mismatches, 3);
    assert_eq!(row.mismatches_at_unchanged_bytes, 3);
    assert_eq!(row.first.as_ref().unwrap().offset, 1);
    let span = row.mismatch_extent.as_ref().unwrap();
    assert_eq!((span.start, span.end, span.runs), (1, 5, 2));
    assert!(row.capture_extent.is_none());
    let linear = r.linear_msc().unwrap();
    assert!(linear.passed(), "{linear}");
    let rebuilt = r.compile_root_msc().unwrap();
    let kernel = Kernel::from_compiled(&rebuilt, s.kernel.tbuf_masks).unwrap();
    let compatible = r.run(&kernel, Layout::Compatible).unwrap();
    assert_eq!(compatible, reference);
    if views || matches!(case, "volume" | "arrays" | "words" | "compare" | "planes" | "stencil") {
        let native = r.compile_native().unwrap();
        let replay = r.run_native(&native).unwrap();
        assert!(replay.passed(), "{replay}");
        if views {
            support::counter::check_view_aliases(&s, &native, case == "views-offset");
        } else if case == "stencil" {
            stencil::verify(&s, &native);
        } else if case == "words" {
            check_atomic_words(&s, &native);
        } else if case == "arrays" {
            // Rebuild two slots for the very same slice. An invalid plane
            // has identical Metal bytes. It must fail on the second slot
            // without making the first slot ambiguous.
            let mut shared = s.clone();
            let slots = shared.slots().unwrap();
            let at = |reg| slots.iter().position(|p| p.class == Class::Srv && p.register == reg).unwrap();
            let Binding::Table { descriptor: first, .. } = shared.bindings[at(4)].clone() else {
                unreachable!()
            };
            let Binding::Table { descriptor, .. } = &mut shared.bindings[at(5)] else {
                unreachable!()
            };
            let Descriptor::Texture { origin: Some(ViewDesc::Explicit(words)), .. } = descriptor else {
                unreachable!()
            };
            assert_eq!(words[5], 1, "copy used the explicit one-mip SRV");
            *descriptor = first;
            let output = slots.iter().position(|p| p.class == Class::Uav).unwrap();
            let Binding::Root { resource, .. } = shared.bindings[output] else { unreachable!() };
            shared.resources[resource as usize].after = support::arrays::expected(true);
            assert!(Runner::new(&shared).unwrap().run_native(&native).unwrap().passed());
            let mut bad = shared;
            let Binding::Table {
                descriptor: Descriptor::Texture { origin: Some(ViewDesc::Explicit(words)), .. },
                ..
            } = &mut bad.bindings[at(5)]
            else {
                unreachable!()
            };
            words[8] = 1;
            let err = Runner::new(&bad).unwrap().run_native(&native).unwrap_err();
            assert!(err.contains("command buffer 0") && err.contains("slot 2: unsupported SRV plane"), "{err}");
        }
    }
    assert_eq!(reference, r.reference().unwrap());
    let mut k = s.kernel.clone();
    k.threads = [2, 1, 1];
    assert!(r.run(&k, Layout::Compatible).unwrap_err().contains("threadgroup"));
    assert!(r.run(&s.kernel, Layout::Linear(&[])).unwrap_err().contains("missing linear"));
    let entry = ResourceLocation {
        resource_type: ResourceType::Srv,
        space: 0,
        slot: 0,
        top_level_offset: 0,
        size_bytes: 24,
        name: String::new(),
    };
    assert!(r.run(&s.kernel, Layout::Linear(&[entry.clone(), entry])).unwrap_err().contains("duplicate"));
    if case == "arrays" {
        assert_eq!(s.resources.len(), 3);
        assert!(s
            .resources
            .iter()
            .any(|r| r.before == vec![0x5b; 128] && r.after == support::arrays::expected(false)));
        let mut slices = vec![];
        for (slot, b) in s.slots().unwrap().iter().zip(&s.bindings) {
            if let Binding::Table { descriptor: Descriptor::Texture { view, .. }, .. } = b {
                assert_eq!((slot.first_register, slot.count), (4, 2));
                slices.push(view.slices);
            }
            if let Binding::Table { descriptor: Descriptor::Buffer { texture: None, .. }, .. } = b {
                if slot.psv_kind == 10 {
                    // RGB32 selected software decoding after this PSO was built.
                    assert!(s.identity.specialization_generation > 0);
                    assert_ne!(s.kernel.tbuf_masks.0 & (1 << 25), 0);
                }
            }
        }
        assert_eq!(slices, [(1, 1), (2, 1)]);
    } else if views {
        check_views(&s, if case == "views-offset" { 1 } else { TYPED_FIRST })
    } else if !matches!(case, "volume" | "words" | "planes" | "compare" | "stencil") {
        check_samplers(dir, file, &s, stat)
    }
}

#[test]
#[ignore = "requires a Metal 4 device, Metal Shader Converter and the Xcode Metal tools"]
fn dispatch_round_trip() {
    if let Ok(task) = std::env::var("D3D12_REPLAY_TEST_CASE") {
        let (action, case) = task.split_once('/').unwrap();
        let file = std::env::current_dir().unwrap().join(format!("{case}.pfd"));
        match action {
            "verify" => verify(case, &file),
            "record" => record(case, &file),
            "live" => support::record(case).unwrap(),
            _ => panic!("unknown child action"),
        }
        return;
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "dispatch-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    build_msl(&dir);
    for case in [
        "disabled",
        "disabled-offset",
        "invalid-grid",
        "native-live",
        "table",
        "static",
        "views",
        "views-offset",
        "arrays",
        "volume",
        "words",
        "planes",
        "compare",
        "stencil",
        "mutate",
        "late-array",
        "late-origin",
        "raw-origin",
        "release",
        "deferred-release",
        "discard",
        "missing",
    ] {
        let file = dir.join(format!("{case}.pfd"));
        let mut cmd = isolated(std::env::current_exe().unwrap(), &dir);
        cmd.args(["--ignored", "--exact", "dispatch_round_trip", "--test-threads=1", "--nocapture"])
            .current_dir(&dir)
            .env("D3D12_REPLAY_TEST_CASE", format!("record/{case}"))
            .env("PORT_ASYNC_COMMIT", if case == "static" { "1" } else { "0" })
            .env("AW2_SUBMIT_COALESCE", if case == "table" { "0" } else { "1" });
        if !matches!(case, "disabled" | "disabled-offset") {
            cmd.env("PORT_D3D12_DISPATCH_CAPTURE", &file).env("PORT_D3D12_DISPATCH_INDEX", "1");
            if case == "native-live" {
                cmd.env("PORT_SHADER_COMPILER", "native")
                    .env("METAL_IRCONVERTER_DYLIB", dir.join("absent.dylib"));
            }
            if matches!(case, "views" | "views-offset") {
                cmd.env("PORT_D3D12_DISPATCH_RECIPE", format!("{:032x}", recipe(false, true)))
                    .env("PORT_D3D12_DISPATCH_INDEX", "0");
                if case == "views" {
                    cmd.env("PORT_D3D12_DISPATCH_TRIGGER", dir.join("start-views"));
                } else {
                    // Only the second grid and its updated root words qualify.
                    cmd.env("PORT_D3D12_DISPATCH_GROUPS", "2,1,1");
                }
            } else if case == "invalid-grid" {
                cmd.env("PORT_D3D12_DISPATCH_GROUPS", "2,1");
            }
        }
        eprintln!("{case} recording\n{}", checked(&mut cmd));
        if matches!(
            case,
            "table"
                | "static"
                | "views"
                | "views-offset"
                | "arrays"
                | "volume"
                | "words"
                | "planes"
                | "compare"
                | "stencil"
        ) {
            cmd.env_remove("PORT_D3D12_DISPATCH_CAPTURE")
                .env("D3D12_REPLAY_TEST_CASE", format!("verify/{case}"));
            eprintln!("{case} replay\n{}", checked(&mut cmd));
            if matches!(case, "planes" | "stencil") {
                cmd.env("D3D12_REPLAY_TEST_CASE", format!("live/{case}"))
                    .env("PORT_SHADER_COMPILER", "native")
                    .env("METAL_IRCONVERTER_DYLIB", dir.join("absent.dylib"));
                eprintln!("live native {case}\n{}", checked(&mut cmd));
                let cached = checked(
                    cli(&dir, &file)
                        .arg("--native")
                        .env("PORT_SHADER_CACHE_FALLBACK", dir.join("shaders"))
                        .env("PATH", dir.join("empty-home")),
                );
                assert!(cached.contains("producer=native-dxil"), "{cached}");
                assert_eq!(cached.matches("MATCH\n").count(), 2, "{cached}");
            }
        }
    }
    fs::remove_dir_all(&dir).unwrap();
}
