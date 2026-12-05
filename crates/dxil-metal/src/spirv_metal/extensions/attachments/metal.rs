//! Only two attributes are outside Naga's IR vocabulary. Carry each through
//! a distinct, fresh flat input location. Verify both the selected IR argument
//! and its unique emitted stage-in field before changing the attribute. No
//! generated variable name, declaration order or shader source spelling is ABI.

use naga::{Binding, Interpolation, Scalar, TypeInner, VectorSize};

use super::{unsupported, Error, ExtensionOutput, Numeric};

#[derive(Clone, Copy)]
pub(super) enum Attribute {
    Layer,
    Color(u8, Numeric),
}

pub(super) fn bind(
    out: &mut ExtensionOutput<'_>,
    location: u32,
    attr: Attribute,
) -> Result<(), Error> {
    let bad = || {
        unsupported(format!(
            "unexpected Metal input attachment field at location {location}"
        ))
    };
    let module = out.prepared.module();
    let mut args = module.entry_points[0]
        .function
        .arguments
        .iter()
        .filter(|a| {
            matches!(a.binding, Some(Binding::Location {
            location: n, interpolation: Some(Interpolation::Flat), ..
        }) if n == location)
        });
    let ty = &module.types[args.next().ok_or_else(bad)?.ty].inner;
    if args.next().is_some() {
        return Err(bad());
    }
    let (expected, replacement) = match (attr, ty) {
        (Attribute::Layer, TypeInner::Scalar(Scalar::U32)) => {
            ("uint", "[[render_target_array_index]]".to_owned())
        }
        (
            Attribute::Color(slot, numeric),
            TypeInner::Vector {
                size: VectorSize::Quad,
                scalar,
            },
        ) if scalar.kind == numeric.kind() && scalar.width == 4 && slot < 8 => {
            let spelling = match numeric {
                Numeric::Float => "metal::float4",
                Numeric::Sint => "metal::int4",
                Numeric::Uint => "metal::uint4",
            };
            (spelling, format!("[[color({slot})]]"))
        }
        _ => return Err(bad()),
    };

    replace_attribute(
        out.msl_source,
        out.metal_function_name,
        location,
        expected,
        &replacement,
    )
    .ok_or_else(bad)
}

fn replace_attribute(
    src: &mut String,
    entry: &str,
    location: u32,
    expected: &str,
    replacement: &str,
) -> Option<()> {
    let token = format!("[[user(loc{location}), flat]]");
    let (before, after) = src.split_once(&token)?;
    if after.contains(&token) || !after.starts_with(';') {
        return None;
    }
    let field = before.lines().last()?;
    let mut parts = field.split_whitespace();
    if parts.next() != Some(expected)
        || !parts
            .next()
            .is_some_and(|s| s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        || parts.next().is_some()
    {
        return None;
    }
    // The enclosing struct must be the stage_in parameter of this exact entry.
    let (_, body) = before.rsplit_once("\nstruct ")?;
    let (structure, fields) = body.split_once(" {\n")?;
    if fields.contains('}') || structure.contains(char::is_whitespace) {
        return None;
    }
    let marker = format!(" {entry}(\n");
    let (declaration, signature) = after.split_once(&marker)?;
    if signature.contains(&marker)
        || declaration.lines().last()?.split_whitespace().next()? != "fragment"
    {
        return None;
    }
    let mut first = signature.lines().next()?.split_whitespace();
    if first.next() != Some(structure)
        || first.next().is_none()
        || !first
            .next()
            .is_some_and(|s| s.trim_end_matches(',') == "[[stage_in]]")
    {
        return None;
    }
    let start = before.len();
    src.replace_range(start..start + token.len(), replacement);
    Some(())
}

#[test]
fn refuses_ambiguous_or_unrelated_stage_fields() {
    let src = "
struct Inputs {
    uint layer [[user(loc2), flat]];
};
fragment void shade(
    Inputs in [[stage_in]]
) {}";
    let bind =
        |s: &mut String| replace_attribute(s, "shade", 2, "uint", "[[render_target_array_index]]");
    for mut bad in [
        src.replace("uint layer", "float layer"),
        src.replace("uint layer", "uint layer[2]"),
        src.replace("Inputs in", "Other in"),
        src.replace("stage_in", "position"),
        src.replace("fragment", "vertex"),
        src.replace("shade", "shade2"),
        src.replace("loc2", "loc12"),
        format!("{src}{src}"),
    ] {
        let copy = bad.clone();
        assert!(bind(&mut bad).is_none());
        assert_eq!(copy, bad);
    }
    let mut renamed = src.replace("layer", "arbitrary_93");
    bind(&mut renamed).unwrap();
    assert!(renamed.contains("uint arbitrary_93 [[render_target_array_index]];"));
}
