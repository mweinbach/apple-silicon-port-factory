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

pub(super) const TABLE: &[u8] = include_bytes!("../fixtures/mad_table.dxil");
pub(super) const TABLE_PRECISE: &[u8] = include_bytes!("../fixtures/mad_table.precise.dxil");
pub(super) const DOTS: &[u8] = include_bytes!("../fixtures/fused_dot.dxil");
pub(super) const DOTS_PRECISE: &[u8] = include_bytes!("../fixtures/fused_dot.precise.dxil");

#[test]
fn dot_contraction_requires_permission_and_preserves_bindings() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let protected = CompileOptions {
        compatibility_flags: crate::compat::DISABLE_NAN_INF_OPTIMIZATION,
        ..Default::default()
    };
    for (code, options) in [
        (DOTS_PRECISE, &opts),
        (DOTS, &protected),
        (TABLE, &protected),
    ] {
        let req = CompileRequest::new(code, Some(&rs), options);
        let passes = Passes {
            fuse_dots: true,
            fuse_mad: true,
            ..Passes::NONE
        };
        assert_eq!(
            translate_with_passes(&req, passes).unwrap(),
            translate_with_passes(&req, Passes::NONE).unwrap()
        );
    }
    let req = CompileRequest::new(DOTS, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        let translate =
            |fuse_dots| translate_with_passes(&req, Passes { fuse_dots, ..base }).unwrap();
        let plain = translate(false);
        let mut fused = translate(true);
        assert_eq!(
            fused.msl.matches("fma(").count(),
            plain.msl.matches("fma(").count() + 6
        );
        let count = fused.optimizations.len();
        fused.optimizations.retain(|o| o.pass != "fuse_dots");
        assert_eq!(count - fused.optimizations.len(), 3);
        fused.msl = plain.msl.clone();
        assert_eq!(fused, plain);
    }
}

#[test]
fn contract_only_nonprecise_calls_and_keep_tagged_loads() {
    let opts = CompileOptions::default();
    let rs = super::waves::two_buffers(RootDescriptorKind::Srv);
    for base in [Passes::NONE, Passes::default()] {
        let run = |code, fuse_mad, fuse_products| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    fuse_mad,
                    fuse_products,
                    ..base
                },
            )
            .unwrap()
        };
        assert_eq!(
            run(TABLE_PRECISE, false, false),
            run(TABLE_PRECISE, true, true)
        );
        for (calls, products, n) in [(true, false, 2), (false, true, 1), (true, true, 3)] {
            let mut plain = run(TABLE, false, false);
            let mut fused = run(TABLE, calls, products);
            assert_eq!(
                fused
                    .optimizations
                    .iter()
                    .filter(|o| o.pass == "fuse_mad")
                    .count(),
                usize::from(calls) * 2
            );
            assert_eq!(
                fused.msl.matches(" = fma(").count(),
                plain.msl.matches(" = fma(").count() + n
            );
            assert_eq!(
                fused.msl.matches(" * ").count() + n,
                plain.msl.matches(" * ").count()
            );
            fused
                .optimizations
                .retain(|o| !matches!(o.pass, "fuse_mad" | "fuse_products"));
            plain.msl.clear();
            fused.msl.clear();
            assert_eq!(plain, fused);
        }
    }
}
