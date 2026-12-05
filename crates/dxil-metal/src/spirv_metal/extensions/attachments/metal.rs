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

    let src = &out.msl_source;
    let token = format!("[[user(loc{location}), flat]]");
    let (before, after) = src.split_once(&token).ok_or_else(bad)?;
    if after.contains(&token) || !after.starts_with(';') {
        return Err(bad());
    }
    let field = before.lines().last().ok_or_else(bad)?;
    let mut parts = field.split_whitespace();
    if parts.next() != Some(expected)
        || !parts
            .next()
            .is_some_and(|s| s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        || parts.next().is_some()
    {
        return Err(bad());
    }
    // The enclosing struct must be the stage_in parameter of this exact entry.
    let (_, body) = before.rsplit_once("\nstruct ").ok_or_else(bad)?;
    let (structure, fields) = body.split_once(" {\n").ok_or_else(bad)?;
    if fields.contains('}') || structure.contains(char::is_whitespace) {
        return Err(bad());
    }
    let (_, signature) = after
        .split_once(&format!(" {}(\n", out.metal_function_name))
        .ok_or_else(bad)?;
    let mut first = signature.lines().next().ok_or_else(bad)?.split_whitespace();
    if first.next() != Some(structure)
        || first.next().is_none()
        || !first
            .next()
            .is_some_and(|s| s.trim_end_matches(',') == "[[stage_in]]")
    {
        return Err(bad());
    }
    let start = before.len();
    out.msl_source
        .replace_range(start..start + token.len(), &replacement);
    Ok(())
}
