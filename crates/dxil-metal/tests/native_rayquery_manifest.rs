//! Optional Metal link tests for authored queries and recorded Tier-1 requests.
//! Report capability declines separately from translations that link.
#![cfg(target_os = "macos")]

use dxil_metal::{
    dxbc::{Container, ProgramKind},
    manifest::Manifest,
    native::native_target,
    native_dxil::{translate, translate_unoptimized, Error, ResourceKind},
    spirv_metal::{MetalTarget, MetalToolchain},
    CompileOptions, CompileRequest, RootSignature, RootSignatureDesc,
};
use std::collections::{BTreeMap, BTreeSet};

const FIXTURES: [(&str, &[u8]); 6] = [
    (
        "compute",
        include_bytes!("../../d3d12-metal/tests/fixtures/rayquery.cs.dxil"),
    ),
    (
        "state",
        include_bytes!("../../d3d12-metal/tests/fixtures/rayquery_state.cs.dxil"),
    ),
    (
        "table",
        include_bytes!("../../d3d12-metal/tests/fixtures/rayquery_table.cs.dxil"),
    ),
    (
        "heap",
        include_bytes!("../../d3d12-metal/tests/fixtures/rayquery_heap.cs.dxil"),
    ),
    (
        "vertex",
        include_bytes!("../../d3d12-metal/tests/fixtures/rayquery_render.vs.dxil"),
    ),
    (
        "pixel",
        include_bytes!("../../d3d12-metal/tests/fixtures/rayquery_render.ps.dxil"),
    ),
];

#[test]
#[ignore = "requires the macOS and iPhoneOS Metal toolchains"]
fn link_authored_query_targets() {
    for target in [MetalTarget::macos(26, 0), MetalTarget::ios(26, 0)] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (name, dxil) in FIXTURES {
            let root = RootSignature::new_deferred(RootSignatureDesc::from_blob(dxil).unwrap());
            let options = CompileOptions::default();
            let req = CompileRequest::new(dxil, Some(&root), &options);
            for (mode, result) in [
                ("optimized", translate(&req)),
                ("unoptimized", translate_unoptimized(&req)),
            ] {
                let t = result.unwrap_or_else(|e| panic!("{name} {mode}: {e}"));
                assert!(t
                    .access
                    .iter()
                    .any(|r| r.read && r.kind == ResourceKind::AccelerationStructure));
                let lib = tools
                    .compile(&t.msl)
                    .unwrap_or_else(|e| panic!("{name} {mode} {target:?}: {e}"));
                assert!(lib.starts_with(b"MTLB"));
                eprintln!("linked {name} {mode} for {target:?}");
            }
        }
    }
}

#[test]
#[ignore = "requires PORT_RAY_QUERY_MANIFEST and the Metal toolchain"]
fn replay_recorded_inline_compute_requests() {
    let manifest = Manifest::load_strict(
        std::env::var_os("PORT_RAY_QUERY_MANIFEST").expect("Tier-1 manifest directory"),
    )
    .unwrap();
    let tools = MetalToolchain::discover(native_target().unwrap()).unwrap();
    let mut external = BTreeSet::new();
    let mut linked_external = BTreeSet::new();
    let mut declines = BTreeMap::new();
    let mut selected = 0;
    let mut linked = 0;
    let mut fixtures = 0;
    let mut traced = 0;
    let mut unbounded = 0;
    let mut invalid = 0;

    for e in &manifest.entries {
        let d = manifest.dxil(e).unwrap();
        if !d.starts_with(b"DXBC") {
            continue;
        }
        let c = Container::parse(&d).expect("recorded DXBC container");
        if c.feature_flags() & (1 << 20) == 0
            || !c.program().is_some_and(|p| p.kind == ProgramKind::Compute)
        {
            continue;
        }
        selected += 1;
        // Local recordings can contain the repository tests. Ignore the
        // 16-byte container checksum when identifying those inputs.
        let fixture = FIXTURES.iter().any(|(_, b)| d[20..] == b[20..]);
        if fixture {
            fixtures += 1;
        } else {
            external.insert(e.dxil_hash);
        }
        let root = |hash| {
            let bytes = manifest.root_signature_blob(hash).unwrap();
            RootSignature::new_deferred(RootSignatureDesc::from_blob(&bytes).unwrap())
        };
        let global = e.root_signature.map(root);
        let local = e.local_root_signature.map(root);
        let request = CompileRequest {
            dxil: &d,
            entry_point: e.entry_point.as_deref(),
            expected_stage: e.expected_stage,
            root_signature: global.as_deref(),
            local_root_signature: local.as_deref(),
            options: &e.options,
        };
        match translate(&request) {
            Ok(t) => {
                let library = tools
                    .compile(&t.msl)
                    .unwrap_or_else(|e2| panic!("Metal link for request {:032x}: {e2}", e.key));
                assert!(library.starts_with(b"MTLB"));
                linked += 1;
                if !fixture
                    && t.access
                        .iter()
                        .any(|r| r.read && r.kind == ResourceKind::AccelerationStructure)
                {
                    traced += 1;
                    linked_external.insert(e.dxil_hash);
                    if t.access
                        .iter()
                        .any(|r| (r.read || r.write) && r.count.is_none())
                    {
                        unbounded += 1;
                    }
                }
            }
            Err(Error::Unsupported(s)) => *declines.entry(s).or_insert(0usize) += 1,
            Err(Error::Invalid(s)) => {
                invalid += 1;
                eprintln!("invalid request {:032x}: {s}", e.key);
            }
        }
    }
    eprintln!("{selected} Tier 1.1 compute requests including {fixtures} from project fixtures, {linked} linked, {invalid} invalid");
    eprintln!(
        "{traced}/{} external requests linked with a scene read, {}/{} distinct external DXIL blobs",
        selected - fixtures, linked_external.len(), external.len()
    );
    eprintln!("{unbounded} of the {traced} linked external query requests still have an unbounded descriptor access");
    for (why, n) in declines {
        eprintln!("{n} declined: {why}");
    }
    assert_ne!(
        selected, 0,
        "manifest contains no Tier 1.1 compute requests"
    );
    assert_eq!(invalid, 0);
}
