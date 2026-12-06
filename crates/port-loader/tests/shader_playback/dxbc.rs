//! D3D10 and D3D11 use the same device backend. Check the installed stages,
//! then open their exact serialized keys from each guest's private cache.
use dxil_metal::{BackendKind, CacheConfig, CompilerPolicy, ShaderCache, ShaderStage};
use std::collections::BTreeSet;
use std::path::Path;

pub(super) fn guest_policy() -> CompilerPolicy {
    let policy = CompilerPolicy::from_env().expect("shader compiler policy");
    if std::env::var_os("PORT_REQUIRE_NATIVE_TESTS").is_some() {
        assert!(
            std::env::var_os("PORT_SHADER_COMPILER").is_none() || policy == CompilerPolicy::Native,
            "PORT_REQUIRE_NATIVE_TESTS conflicts with PORT_SHADER_COMPILER={}",
            policy.as_str()
        );
        return CompilerPolicy::Native;
    }
    policy
}

pub(super) type Evidence = (String, BTreeSet<(ShaderStage, String, u128)>);

pub(super) fn evidence(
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
            "gs" => ShaderStage::Geometry,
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

pub(super) fn check_entries(dir: &Path, (ns, entries): &Evidence) {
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
        eprintln!("verified {stage:?} producer={producer} key={key:032x} namespace={ns}");
    }
    assert_eq!(cache.stats().disk_errors, 0, "invalid private shader entry");
    assert_eq!(cache.stats().disk_hits, entries.len() as u64);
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
