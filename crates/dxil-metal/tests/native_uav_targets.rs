//! Check destination toolchains independently of dispatch on the host GPU.
#![cfg(target_os = "macos")]

use dxil_metal::{
    native_dxil::{translate, translate_unoptimized},
    root_signature::flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
    spirv_metal::{MetalTarget, MetalToolchain},
    CompileOptions, CompileRequest, RootSignature, RootSignatureDesc,
};

#[test]
#[ignore = "requires the macOS and iPhoneOS Metal toolchains"]
fn link_extended_uav_targets() {
    let fixtures: [(&str, &[u8]); 12] = [
        (
            "signed coherent prefix",
            include_bytes!("../src/native_dxil/fixtures/coherent_prefix.dxil"),
        ),
        (
            "coherent texture ticket",
            include_bytes!("../src/native_dxil/fixtures/coherent_ticket.dxil"),
        ),
        (
            "group only",
            include_bytes!("../src/native_dxil/fixtures/group_only66.dxil"),
        ),
        (
            "counter and data atomics",
            include_bytes!("../src/native_dxil/fixtures/counter_data.dxil"),
        ),
        (
            "counter65",
            include_bytes!("../src/native_dxil/fixtures/counters65.dxil"),
        ),
        (
            "counter66",
            include_bytes!("../src/native_dxil/fixtures/counters66.dxil"),
        ),
        (
            "heap counter",
            include_bytes!("../src/native_dxil/fixtures/direct_counter.dxil"),
        ),
        (
            "heap coherent",
            include_bytes!("../src/native_dxil/fixtures/coherent66.dxil"),
        ),
        (
            "publish65",
            include_bytes!("../src/native_dxil/fixtures/publish65.dxil"),
        ),
        (
            "publish66",
            include_bytes!("../src/native_dxil/fixtures/publish66.dxil"),
        ),
        (
            "publish68",
            include_bytes!("../src/native_dxil/fixtures/publish68.dxil"),
        ),
        (
            "group68",
            include_bytes!("../src/native_dxil/fixtures/local_scope68.dxil"),
        ),
    ];
    for target in [MetalTarget::macos(26, 0), MetalTarget::ios(26, 0)] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (name, dxil) in fixtures {
            let mut desc = RootSignatureDesc::covering_dxil(dxil).unwrap();
            if desc.parameters.is_empty() {
                desc.flags |= CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED;
            }
            let root = RootSignature::new_deferred(desc);
            let options = CompileOptions::default();
            let req = CompileRequest::new(dxil, Some(&root), &options);
            for translate in [translate, translate_unoptimized] {
                let t = translate(&req).unwrap_or_else(|e| panic!("{name}: {e}"));
                assert!(t.access.iter().any(|r| r.counter || r.globally_coherent));
                let lib = tools
                    .compile(&t.msl)
                    .unwrap_or_else(|e| panic!("{name} {target:?}: {e}"));
                assert!(lib.starts_with(b"MTLB"));
            }
            eprintln!("linked both modes for {name} on {target:?}");
        }
    }
}
