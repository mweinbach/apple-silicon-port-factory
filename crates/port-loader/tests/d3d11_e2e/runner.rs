//! Each Windows guest runs in two processes. Only its private shader and PSO
//! directories are shared. Read the installed stage and the serialized entry
//! independently so a requested policy or a namespace alone can never pass.

use dxil_metal::{BackendKind, CacheConfig, CompilerPolicy, ShaderCache, ShaderStage};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const SANDBOX: &str = r#"
(version 1)
(allow default)
(deny file-read* (regex #"/(libmetalirconverter|libdxilconv)([.][^/]*)?[.]dylib$"))
(deny process-exec (regex #"/(metal-shaderconverter|dxilconv)$"))
"#;

fn without_converters(exe: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/sandbox-exec");
    cmd.args(["-p", SANDBOX, exe])
        .env_remove("METAL_IRCONVERTER_DYLIB")
        .env_remove("AW2_DXILCONV");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("DYLD_") {
            cmd.env_remove(k);
        }
    }
    cmd
}

// Check the profile before relying on it. These files contain no executable
// code. A broken profile or an unavailable sandbox must fail the test.
fn verify_sandbox(dir: &Path) {
    for (name, allowed) in [
        ("control", true),
        ("libmetalirconverter.dylib", false),
        ("libdxilconv.dylib", false),
    ] {
        let file = dir.join(name);
        fs::write(&file, b"probe").unwrap();
        let out = without_converters("/bin/cat")
            .arg(&file)
            .output()
            .expect("macOS sandbox-exec");
        assert_eq!(
            out.status.success(),
            allowed,
            "sandbox probe {name}: {out:?}"
        );
    }
}

type Evidence = (String, BTreeSet<(ShaderStage, String, u128)>);

fn evidence(
    log: &str,
    policy: CompilerPolicy,
    required_backend: Option<BackendKind>,
    expected: &[&str],
) -> Result<Evidence, String> {
    let mut namespace = None;
    let mut entries = BTreeSet::new();
    // One distinct installed key for each requested stage occurrence. Linked
    // pipelines may additionally specialize a shared pixel stage per vertex stage.
    let mut missing = expected.to_vec();
    for record in log
        .lines()
        .filter_map(|line| line.split_once(" d3d11_shader] D3D11_PSO ").map(|(_, r)| r))
    {
        let field = |key: &str| {
            record
                .split_whitespace()
                .find_map(|w| w.strip_prefix(key))
                .ok_or_else(|| format!("missing {key} in {record}"))
        };
        let stage = field("stage=")?;
        let kind = match stage {
            "vs" => ShaderStage::Vertex,
            "ps" => ShaderStage::Fragment,
            "cs" => ShaderStage::Compute,
            _ => return Err(format!("unexpected stage {stage}")),
        };
        let producer = field("producer=")?;
        let valid = match policy {
            CompilerPolicy::Native => producer == "native-dxbc",
            CompilerPolicy::Msc => producer == "msc",
            CompilerPolicy::PreferNative => matches!(producer, "native-dxbc" | "msc"),
        };
        if !valid {
            return Err(format!("unexpected producer for {stage}: {producer}"));
        }
        let backend = match field("backend=")? {
            "CacheOnly" => BackendKind::CacheOnly,
            "InProcess" => BackendKind::InProcess,
            "Helper" => BackendKind::Helper,
            other => return Err(format!("unknown backend {other}")),
        };
        if required_backend.map_or(backend == BackendKind::CacheOnly, |want| backend != want) {
            return Err(format!(
                "unexpected backend {backend:?} (required {required_backend:?})"
            ));
        }
        let ns = field("namespace=")?;
        let expected_policy = (policy != CompilerPolicy::Msc).then_some(policy);
        if ns.is_empty()
            || ns.starts_with('.')
            || ns.contains('/')
            || CompilerPolicy::from_namespace(ns) != expected_policy
            || namespace.replace(ns).is_some_and(|old| old != ns)
        {
            return Err(format!("unexpected shader namespace {ns}"));
        }
        let hex = field("key=")?;
        let key = u128::from_str_radix(hex, 16).map_err(|_| format!("bad shader key {hex}"))?;
        if key == 0 || hex.len() != 32 {
            return Err(format!("bad shader key {hex}"));
        }
        if !expected.contains(&stage) {
            return Err(format!("unexpected stage {stage}"));
        }
        if entries.insert((kind, producer.to_owned(), key)) {
            if let Some(i) = missing.iter().position(|&s| s == stage) {
                missing.swap_remove(i);
            }
        }
    }
    if !missing.is_empty() {
        return Err(format!(
            "missing installed stages {missing:?}, saw {entries:?}"
        ));
    }
    Ok((namespace.ok_or("no installed shaders")?.to_owned(), entries))
}

fn check_entries(dir: &Path, (ns, entries): &Evidence) {
    let cache = ShaderCache::new(
        CacheConfig {
            disk_dir: Some(dir.to_owned()),
            memory_limit_bytes: 0,
        },
        ns,
    );
    assert_eq!(cache.namespace(), ns);
    for (stage, producer, key) in entries {
        let file = cache.entry_path(*key).unwrap();
        assert!(
            file.is_file(),
            "missing private shader entry {}",
            file.display()
        );
        let sh = dxil_metal::cache::run_cache_only(|| {
            cache.get_or_compile(*key, || panic!("unexpected compile"))
        })
        .unwrap_or_else(|e| panic!("read {}: {e}", file.display()));
        assert_eq!(sh.stage, *stage);
        assert_eq!(sh.producer.as_str(), producer);
        assert_eq!(sh.key, *key);
        if sh.producer == dxil_metal::ShaderProducer::NativeDxbc {
            assert!(
                matches!(
                    &sh.native_bindings,
                    Some(dxil_metal::native::NativeBindings::Dxbc(_))
                ),
                "missing original DXBC bindings in {}",
                file.display()
            );
        }
        eprintln!("D3D11 verified {stage:?} producer={producer} key={key:032x} namespace={ns}");
    }
    assert_eq!(cache.stats().disk_errors, 0, "invalid private shader entry");
    assert_eq!(cache.stats().disk_hits, entries.len() as u64);
}

pub(super) fn run_guest(
    dir: &Path,
    exe: &Path,
    headless: bool,
    expected: &[&str],
    check: impl Fn(&str, &Path),
) {
    let policy = super::guest_policy();
    let cold_backend = if std::env::var_os("PORT_SHADER_BACKEND").is_some() {
        BackendKind::from_env()
    } else {
        Some(BackendKind::InProcess)
    };
    assert_ne!(
        cold_backend,
        Some(BackendKind::CacheOnly),
        "the cold pass needs a compiler"
    );
    let cache = dir.join("shaders");
    assert!(!cache.exists(), "guest requires a cold private cache");
    verify_sandbox(dir);
    let mut cold: Option<Evidence> = None;
    for replay in [false, true] {
        let pass = if replay { "cache-only" } else { "cold" };
        let backend = if replay {
            Some(BackendKind::CacheOnly)
        } else {
            cold_backend
        };
        let work = dir.join(pass);
        eprintln!(
            "D3D11 {pass}, policy={}, required backend={backend:?}",
            policy.as_str()
        );
        let (log, ctl) = launch(
            &work,
            dir,
            exe,
            headless,
            policy,
            cold.as_ref().map(|e| e.0.as_str()),
        );
        check(&log, &ctl);
        for line in log
            .lines()
            .filter(|s| s.contains("D3D11_E2E:") || s.contains("D3D11_SPARSE:"))
        {
            eprintln!("{line}");
        }
        let actual = evidence(&log, policy, backend, expected)
            .unwrap_or_else(|e| panic!("{pass}: {e}\n{log}"));
        check_entries(&cache, &actual);
        if let Some(first) = &cold {
            assert_eq!(&actual, first, "replay changed installed stages");
        } else {
            cold = Some(actual);
        }
    }
}

fn launch(
    work: &Path,
    dir: &Path,
    exe: &Path,
    headless: bool,
    policy: CompilerPolicy,
    replay: Option<&str>,
) -> (String, PathBuf) {
    let logs = work.join("logs");
    let drive = work.join("drive_c");
    let ctl = work.join("ctl");
    for sub in [&logs, &drive, &ctl, &work.join("aot"), &work.join("home")] {
        fs::create_dir_all(sub).unwrap();
    }
    fs::write(ctl.join("cmd.txt"), "shot d3d11_frame.png\n").unwrap();
    let runner = env!("CARGO_BIN_EXE_port-runner");
    let mut cmd = if policy == CompilerPolicy::Native || replay.is_some() {
        let mut cmd = without_converters(runner);
        cmd.env("HOME", work.join("home"));
        cmd
    } else {
        Command::new(runner)
    };
    for key in [
        "PORT_MANIFEST",
        "PORT_GAME_DIR",
        "PORT_SHADER_SELECTION",
        "PORT_REQUIRED_SHADER_NAMESPACE",
        "PORT_SHADER_FINGERPRINT",
        "AW2_SHADER_FINGERPRINT",
        "AW2_SHADER_CACHE",
        "AW2_PSO_CACHE",
        "AW2_SHADER_MANIFEST",
        "AW2_PSO_MANIFEST",
        "AW2_SHADER_BACKEND",
        "PORT_SHADER_MANIFEST_FALLBACK",
        "PORT_PSO_MANIFEST_FALLBACK",
    ] {
        cmd.env_remove(key);
    }
    let backend = std::env::var("PORT_SHADER_BACKEND").unwrap_or_else(|_| "inprocess".into());
    cmd.arg("--pe")
        .arg(exe)
        .env("PORT_SHADER_COMPILER", policy.as_str())
        .env("PORT_SHADER_BACKEND", backend)
        .env("PORT_SHADER_CACHE", dir.join("shaders"))
        .env("PORT_PSO_CACHE", dir.join("pso"))
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_SHADER_MANIFEST", "off")
        .env("PORT_PSO_MANIFEST", "off")
        .env("PORT_LOG_DIR", &logs)
        .env("PORT_AOT_DIR", work.join("aot"))
        .env("PORT_CONTROL_DIR", &ctl)
        .env("AW2_DRIVE_C", &drive)
        .env("TRANSLATOR_HOME", &drive)
        .env("RUST_LOG", "info,d3d11_shader=debug")
        // File-backed output keeps verbose validation from blocking on a full pipe.
        .stdout(fs::File::create(logs.join("stdout")).unwrap())
        .stderr(fs::File::create(logs.join("stderr")).unwrap());
    if let Some(ns) = replay {
        cmd.env("PORT_SHADER_BACKEND", "cache-only")
            .env("PORT_SHADER_FINGERPRINT", ns)
            // Exercise policy inheritance from the exact packaged namespace.
            // Evidence still has to satisfy the policy of the cold pass.
            .env_remove("PORT_SHADER_COMPILER");
    }
    if headless {
        cmd.env("PORT_HEADLESS", "1").env("AW2_HEADLESS", "1");
    } else {
        cmd.env_remove("PORT_HEADLESS").env_remove("AW2_HEADLESS");
    }
    let mut child = cmd.spawn().expect("spawn port-runner");
    let deadline = Instant::now() + Duration::from_secs(120);
    let code = loop {
        if let Some(st) = child.try_wait().expect("wait for port-runner") {
            break st.code();
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    let mut log = String::new();
    for name in ["port-runner.log", "stdout", "stderr"] {
        if let Ok(bytes) = fs::read(logs.join(name)) {
            log.push_str(&String::from_utf8_lossy(&bytes));
            log.push('\n');
        }
    }
    assert_eq!(
        code,
        Some(0),
        "port-runner failed or timed out (exit={code:?})\n{log}"
    );
    for error in [
        "FAIL:",
        "PANIC",
        "UNIMPLEMENTED",
        "format conversion not implemented",
        "MTLDebugComputeCommandEncoder",
        "MTLDebugRenderCommandEncoder",
        "failed assertion",
    ] {
        assert!(!log.contains(error), "guest reported {error:?}\n{log}");
    }
    (log, ctl)
}

#[test]
fn required_native_needs_all_installed_stages_and_rejects_mixed_or_stale_evidence() {
    let ns = "pf2-native-0123456789abcdef0123456789abcdef";
    let line = format!("[time DEBUG d3d11_shader] D3D11_PSO stage=cs producer=native-dxbc key=00000000000000000000000000000001 backend=InProcess namespace={ns}");
    let local = Some(BackendKind::InProcess);
    let check = |s: &str| evidence(s, CompilerPolicy::Native, local, &["cs"]);
    assert!(check(&line).is_ok());
    assert!(check("PORT_SHADER_COMPILER=native\nD3D11_E2E: PASS ALL").is_err());
    assert!(evidence(&line, CompilerPolicy::Native, local, &["cs", "ps"]).is_err());
    assert!(evidence(
        &format!("{line}\n{line}"),
        CompilerPolicy::Native,
        local,
        &["cs", "cs"]
    )
    .is_err());
    for other in [BackendKind::CacheOnly, BackendKind::Helper] {
        assert!(evidence(&line, CompilerPolicy::Native, Some(other), &["cs"]).is_err());
    }
    for wrong in ["msc", "unrecorded", "native-dxil"] {
        assert!(check(&format!("{line}\n{}", line.replace("native-dxbc", wrong))).is_err());
    }
    assert!(check(&line.replace("pf2-native-", "pf2-mixed-")).is_err());
    assert!(check(&line.replace("key=", "missing=")).is_err());
}
