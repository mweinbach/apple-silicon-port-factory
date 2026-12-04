use super::*;

#[test]
fn decline_ambiguous_extension_slots_and_raster_order_separately() {
    let opts = CompileOptions::default();
    for (bytes, reason) in [
        (
            &include_bytes!("../fixtures/extension_sized.dxil")[..],
            "NVAPI",
        ),
        (
            &include_bytes!("../../../../d3d12-metal/tests/fixtures/rov.ps.dxil")[..],
            "rasterizer-ordered",
        ),
    ] {
        let e = translate(&CompileRequest::new(bytes, None, &opts)).unwrap_err();
        assert!(e.is_unsupported() && e.to_string().contains(reason), "{e}");
    }
}
