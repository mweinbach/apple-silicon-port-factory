//! Naga 30 validates a comparison at explicit mip zero as SampleLevel::Zero,
//! but its MSL writer spells that case without a level argument. In fragments
//! that selects an implicit derivative LOD. The writer *does* spell Exact as
//! metal::level(...). Supply the same constant to that formatting path only.

use std::borrow::Cow;

use naga::{Expression, Function, Literal, Module, SampleLevel, Span};

use super::{unsupported, Error};

fn needs_level(e: &Expression) -> bool {
    matches!(
        e,
        Expression::ImageSample {
            level: SampleLevel::Zero,
            depth_ref: Some(_),
            gather: None,
            ..
        }
    )
}

fn functions(module: &mut Module) -> impl Iterator<Item = &mut Function> {
    module
        .functions
        .iter_mut()
        .map(|(_, f)| f)
        .chain(module.entry_points.iter_mut().map(|ep| &mut ep.function))
}

/// Include the literal in the final validated expression arena. It has no
/// dependencies, side effects, binding, name or control-flow scope.
pub(super) fn add_literals(module: &mut Module) -> bool {
    let mut changed = false;
    for f in functions(module) {
        if f.expressions.iter().any(|(_, e)| needs_level(e)) {
            f.expressions
                .append(Expression::Literal(Literal::F32(0.)), Span::UNDEFINED);
            changed = true;
        }
    }
    changed
}

pub(super) fn writer_view(module: &Module) -> Result<Cow<'_, Module>, Error> {
    let mut out = Cow::Borrowed(module);
    if !module
        .functions
        .iter()
        .map(|(_, f)| f)
        .chain(module.entry_points.iter().map(|ep| &ep.function))
        .any(|f| f.expressions.iter().any(|(_, e)| needs_level(e)))
    {
        return Ok(out);
    }
    for f in functions(out.to_mut()) {
        if !f.expressions.iter().any(|(_, e)| needs_level(e)) {
            continue;
        }
        let zero = f
            .expressions
            .iter()
            .last()
            .and_then(|(h, e)| {
                matches!(e,Expression::Literal(Literal::F32(v)) if *v==0.).then_some(h)
            })
            .ok_or_else(|| unsupported("missing validated comparison level zero"))?;
        for (_, e) in f.expressions.iter_mut() {
            if needs_level(e) {
                if let Expression::ImageSample { level, .. } = e {
                    *level = SampleLevel::Exact(zero);
                }
            }
        }
    }
    Ok(out)
}

/// Metal Shading Language spec, graphics functions. Force changes observable
/// storage side effects of rejected fragments. Conservative depth only permits
/// an optimization, so keep ordinary late tests and the original depth result.
pub(super) fn fragment_tests(
    ep: &naga::EntryPoint,
    name: &str,
    source: &mut String,
) -> Result<(), Error> {
    if ep.early_depth_test != Some(naga::EarlyDepthTest::Force) {
        return Ok(());
    }
    if source.contains("[[depth(") || source.contains("[[stencil]]") {
        return Err(unsupported(
            "Metal early fragment tests forbid depth or stencil outputs",
        ));
    }
    // Require the exact emitted declaration, including the final function
    // name. A writer format change must not silently revert to late tests.
    let bad = || unsupported("cannot identify a unique Metal fragment declaration for early tests");
    let mut entries = source.match_indices("\nfragment ");
    let (at, _) = entries.next().ok_or_else(bad)?;
    let line = source[at + 1..].lines().next().ok_or_else(bad)?;
    if entries.next().is_some()
        || source.contains("[[early_fragment_tests]]")
        || !line.ends_with(&format!(" {name}("))
    {
        return Err(bad());
    }
    source.insert_str(at + 1, "[[early_fragment_tests]]\n");
    Ok(())
}
