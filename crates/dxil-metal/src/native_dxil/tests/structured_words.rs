use super::*;

#[test]
fn narrow_only_ordinary_compute_srv_fields() {
    assert!(!Passes::NONE.structured_words);
    assert_eq!(
        Passes::default().structured_words,
        cfg!(feature = "experimental-structured-words")
    );
    let unbounded = root(vec![
        Param::Descriptor(
            RootDescriptorKind::Srv,
            RootDescriptor {
                shader_register: 0,
                register_space: 0,
                flags: 0,
            },
        ),
        Param::DescriptorTable(vec![range(Class::Uav, 0, 1, 0)]),
    ]);
    let opts = CompileOptions::default();
    for (shader, rs, sites, lanes) in [
        (GUARD, guard_root(), 2, 2),
        (CONTROL, control_root(), 1, 2),
        (GUARD, unbounded, 0, 0),
        (NUMERIC, numeric_root(false), 0, 0),
    ] {
        let req = CompileRequest::new(shader, Some(&rs), &opts);
        for base in [Passes::NONE, Passes::default()] {
            let compile = |structured_words| {
                translate_with_passes(
                    &req,
                    Passes {
                        structured_words,
                        ..base
                    },
                )
                .unwrap()
            };
            let old = compile(false);
            let new = compile(true);
            assert_eq!(old.reflection, new.reflection);
            assert_eq!(old.access, new.access);
            assert_eq!(old.group_refinements, new.group_refinements);
            assert_eq!(old.msl.matches("uint pf_base = min(").count(), 0);
            assert_eq!(new.msl.matches("uint pf_base = min(").count(), sites);
            assert_eq!(
                new.optimizations
                    .iter()
                    .filter(|o| o.pass == "structured_words")
                    .count(),
                sites
            );
            assert_eq!(new.msl.matches(" < (uint(size) >> 2)").count(), lanes);
            assert_eq!(
                old.msl.matches("pf_load(p,").count(),
                new.msl.matches("pf_load(p,").count() + lanes
            );
            assert_eq!(
                old.msl.matches("pf_store(p,").count(),
                new.msl.matches("pf_store(p,").count()
            );
            if sites == 0 {
                assert_eq!(old, new);
            }
        }
    }
}

#[test]
fn reject_unproven_fields_and_aliases() {
    let rs = guard_root();
    let mut ir = imported(GUARD);
    let mut plan = verify::check(&ir, Some(&rs)).unwrap();
    let count = |ir: &ir::Shader, plan: &bindings::Plan| {
        let mut changes = Vec::new();
        let sites = emit::StructuredWords::derive(ir, plan, &mut changes);
        assert_eq!(sites.len(), changes.len());
        sites.len()
    };
    assert_eq!(count(&ir, &plan), 2);
    ir.disable_optimizations = true;
    assert_eq!(count(&ir, &plan), 0);
    ir.disable_optimizations = false;
    let srv = plan
        .access
        .iter()
        .position(|r| r.class == Class::Srv)
        .unwrap();
    let uav = plan
        .access
        .iter()
        .position(|r| r.class == Class::Uav)
        .unwrap();
    let original = plan.access[srv].clone();
    for change in [
        |r: &mut bindings::ResourceAccess| r.index_value = Some(0),
        |r: &mut bindings::ResourceAccess| r.count = None,
        |r: &mut bindings::ResourceAccess| r.globally_coherent = true,
        |r: &mut bindings::ResourceAccess| r.raster_ordered = true,
        |r: &mut bindings::ResourceAccess| r.guarded_raw = true,
        |r: &mut bindings::ResourceAccess| r.write = true,
    ] {
        change(&mut plan.access[srv]);
        assert_eq!(count(&ir, &plan), 0);
        plan.access[srv] = original.clone();
    }
    plan.access[uav].atomic = true;
    assert_eq!(count(&ir, &plan), 0);
    plan.access[uav].atomic = false;
    for i in ir.blocks.iter_mut().flat_map(|b| &mut b.code) {
        if matches!(
            i.op,
            ir::Op::Dx {
                opcode: 68 | 139,
                ..
            }
        ) {
            i.args[2] = i.args[1];
        }
    }
    assert_eq!(count(&ir, &plan), 0);
}
