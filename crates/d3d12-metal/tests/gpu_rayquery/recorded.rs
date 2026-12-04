//! Reconstruct production compute pipelines from an external Tier-1 manifest.
//! The manifest has shader inputs and roots, but no dispatch data.
use super::{ready, ComputePipeline};
use dxil_metal::{
    dxbc::{Container, ProgramKind},
    manifest::Manifest,
    native::NativeBindings,
    native_dxil::{translate, Error, ResourceKind},
    CompileOptions, CompileRequest, CompilerPolicy, RootSignature, RootSignatureDesc,
    ShaderProducer, ShaderStage,
};
use std::collections::BTreeSet;

#[test]
#[ignore = "requires PORT_RAY_QUERY_MANIFEST, strict native compilation and a ray tracing device"]
fn recorded_compute_pipelines() {
    assert_eq!(CompilerPolicy::from_env().unwrap(), CompilerPolicy::Native);
    assert!(ready());
    let m = Manifest::load_strict(
        std::env::var_os("PORT_RAY_QUERY_MANIFEST").expect("Tier-1 manifest directory"),
    )
    .unwrap();
    let mut built = BTreeSet::new();
    let (mut declined, mut matched, mut different) = (0, 0, 0);
    for e in &m.entries {
        let d = m.dxil(e).unwrap();
        if !d.starts_with(b"DXBC") {
            continue;
        }
        let c = Container::parse(&d).unwrap();
        if c.feature_flags() & (1 << 20) == 0
            || !c.program().is_some_and(|p| p.kind == ProgramKind::Compute)
        {
            continue;
        }
        let root = |hash| {
            let blob = m.root_signature_blob(hash).unwrap();
            RootSignature::new_deferred(RootSignatureDesc::from_blob(&blob).unwrap())
        };
        let global = e.root_signature.map(root);
        let local = e.local_root_signature.map(root);
        let recorded = CompileRequest {
            dxil: &d,
            entry_point: e.entry_point.as_deref(),
            expected_stage: e.expected_stage,
            root_signature: global.as_deref(),
            local_root_signature: local.as_deref(),
            options: &e.options,
        };
        let t = match translate(&recorded) {
            Ok(t) => t,
            Err(Error::Unsupported(_)) => {
                declined += 1;
                continue;
            }
            Err(e2) => panic!("invalid recorded request {:032x}: {e2}", e.key),
        };
        // ComputePipeline selects the compute entry and runtime default
        // options. Count a named offline entry only if the full translations
        // (including MSL, reflection and verified bindings) agree.
        let opts = CompileOptions::default();
        let runtime = CompileRequest::new(&d, global.as_deref(), &opts).stage(ShaderStage::Compute);
        if global.is_none() || translate(&runtime).as_ref().ok() != Some(&t) {
            different += 1;
            eprintln!("no equivalent runtime recipe for {:032x}", e.key);
            continue;
        }
        assert!(t
            .access
            .iter()
            .any(|r| r.read && r.kind == ResourceKind::AccelerationStructure));
        matched += 1;
        if built.insert((e.dxil_hash, e.root_signature)) {
            let p = ComputePipeline::new(global.unwrap(), &d, "recorded inline query")
                .unwrap_or_else(|err| panic!("pipeline for {:032x}: {err}", e.key));
            assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
            assert_eq!(
                p.shader.native_bindings.as_ref(),
                Some(&NativeBindings::Dxil(t.access))
            );
        }
    }
    eprintln!("built {} distinct shader/root pipelines for {matched} requests, {declined} capability declines, {different} without equivalent runtime recipes", built.len());
    assert!(
        !built.is_empty(),
        "no recorded native inline pipelines were exercised"
    );
}
