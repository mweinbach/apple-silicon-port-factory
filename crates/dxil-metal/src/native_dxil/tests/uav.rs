use super::*;

#[test]
fn decline_ambiguous_extension_slots() {
    let opts = CompileOptions::default();
    let bytes = include_bytes!("../fixtures/extension_sized.dxil");
    let e = translate(&CompileRequest::new(bytes, None, &opts)).unwrap_err();
    assert!(e.is_unsupported() && e.to_string().contains("NVAPI"), "{e}");
}
