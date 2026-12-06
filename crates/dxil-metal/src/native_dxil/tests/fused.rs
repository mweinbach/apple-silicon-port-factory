use super::*;

pub(super) const FAST: &[u8] = include_bytes!("../fixtures/fused.dxil");
pub(super) const STRICT: &[u8] = include_bytes!("../fixtures/fused.precise.dxil");

#[test]
fn loop_metadata_keeps_the_function_on_the_original_path() {
    fn permits(bytes: &[u8]) -> bool {
        let c = dxbc::Container::parse(bytes).unwrap();
        let bits = crate::bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
        let module = super::super::stream::module(bits).unwrap();
        let md = super::super::metadata::Metadata::parse(&module).unwrap();
        super::super::refactor::allowed(&module, &md, 0, &super::super::ir::Shader::default())
    }
    assert!(permits(FAST));
    // Both loop attachments remain outside the branch-hint whitelist.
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
