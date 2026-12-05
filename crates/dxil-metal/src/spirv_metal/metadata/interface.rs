//! Typed entry evidence after specialization and validation. Extensions can
//! adapt this interface later and must describe their host contract separately.

use naga::{ArraySize, Binding, EntryPoint, Handle, Module, Type, TypeInner};

use super::string;

fn optional<T: std::fmt::Debug>(v: Option<T>) -> String {
    v.map_or_else(|| "null".into(), |v| string(&format!("{v:?}")))
}

fn leaf(module: &Module, ty: Handle<Type>, binding: Option<&Binding>, list: &mut Vec<String>) {
    let inner = &module.types[ty].inner;
    let Some(binding) = binding else {
        if let TypeInner::Struct { members, .. } = inner {
            for member in members {
                leaf(module, member.ty, member.binding.as_ref(), list);
            }
        }
        return;
    };
    let b = match *binding {
        Binding::BuiltIn(id) => format!(r#""builtin":{}"#, string(&format!("{id:?}"))),
        Binding::Location {
            location,
            interpolation,
            sampling,
            blend_src,
            per_primitive,
        } => {
            let blend = blend_src.map_or_else(|| "null".into(), |i| i.to_string());
            format!(
                r#""location":{location},"interpolation":{},"sampling":{},"blend_src":{blend},"per_primitive":{per_primitive}"#,
                optional(interpolation),
                optional(sampling)
            )
        }
    };
    let (element, array) = match *inner {
        TypeInner::Array {
            base,
            size: ArraySize::Constant(n),
            ..
        } => (&module.types[base].inner, format!(r#","array_length":{n}"#)),
        _ => (inner, String::new()),
    };
    let (scalar, lanes) = match *element {
        TypeInner::Scalar(s) => (s, 1),
        TypeInner::Vector { size, scalar } => (scalar, size as u8),
        _ => {
            // Keep the binding observable even for future aggregate builtins.
            list.push(format!(
                r#"{{{b},"ir_type":{}}}"#,
                string(&format!("{inner:?}"))
            ));
            return;
        }
    };
    list.push(format!(
        r#"{{{b},"scalar":"{:?}","width_bytes":{},"lanes":{lanes}{array}}}"#,
        scalar.kind, scalar.width
    ));
}

pub(super) fn describe(module: &Module, ep: &EntryPoint, has_extensions: bool) -> String {
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    for arg in &ep.function.arguments {
        leaf(module, arg.ty, arg.binding.as_ref(), &mut inputs);
    }
    if let Some(r) = &ep.function.result {
        leaf(module, r.ty, r.binding.as_ref(), &mut outputs);
    }
    format!(
        r#"{{"before_extension_emission":true,"has_extensions":{has_extensions},"early_depth_test":{},"inputs":[{}],"outputs":[{}]}}"#,
        optional(ep.early_depth_test),
        inputs.join(","),
        outputs.join(",")
    )
}
