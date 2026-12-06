use super::*;

pub(super) const FAST: &[u8] = include_bytes!("../fixtures/fused.dxil");
pub(super) const STRICT: &[u8] = include_bytes!("../fixtures/fused.precise.dxil");

#[test]
fn attached_metadata_keeps_the_function_on_the_original_path() {
    fn permits(bytes: &[u8]) -> bool {
        let c = dxbc::Container::parse(bytes).unwrap();
        let bits = crate::bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
        super::super::fused::allowed(&super::super::stream::module(bits).unwrap(), 0)
    }
    assert!(permits(FAST));
    // This fixture has two loop attachments. Until their meaning is
    // available to the emitter, the conservative veto covers all kinds.
    assert!(!permits(include_bytes!("../fixtures/paths.dxil")));
}

#[test]
fn preserves_precise_and_shared_products() {
    let opts = CompileOptions::default();
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    for base in [Passes::NONE, Passes::default()] {
        let translate = |dxil, fuse_products| {
            translate_with_passes(
                &CompileRequest::new(dxil, Some(&rs), &opts),
                Passes {
                    fuse_products,
                    ..base
                },
            )
            .unwrap()
        };
        assert_eq!(translate(STRICT, false), translate(STRICT, true));
        let mut plain = translate(FAST, false);
        let mut fused = translate(FAST, true);
        assert_eq!(
            fused
                .optimizations
                .iter()
                .filter(|o| o.pass == "fuse_products")
                .count(),
            3
        );
        assert_eq!(
            fused.msl.matches(" = fma(").count(),
            plain.msl.matches(" = fma(").count() + 3
        );
        assert_eq!(
            fused.msl.matches(" * ").count() + 3,
            plain.msl.matches(" * ").count()
        );
        assert!(fused.msl.contains(" = fma(-("));
        assert!(fused.msl.contains(", -("));
        fused.optimizations.retain(|o| o.pass != "fuse_products");
        plain.msl.clear();
        fused.msl.clear();
        assert_eq!(plain, fused);
    }
}
