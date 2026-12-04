//! Inspection view shared by source-only CLI reports and compiled entries.
use crate::{native_sm13 as sm, ResourceLocation, ResourceType, ShaderReflection, StageInfo};

fn io(items: &[sm::Io]) -> String {
    items
        .iter()
        .map(|i| {
            let semantic = i.semantic.map_or_else(
                || "null".to_owned(),
                |s| format!(r#"{{"usage":{},"index":{}}}"#, s.usage, s.index),
            );
            format!(
                r#"{{"register":"{:?}","mask":{},"semantic":{semantic}}}"#,
                i.register, i.mask
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}

pub(super) fn reflect(t: &sm::Translation, stage_key: u128, optimize: bool) -> ShaderReflection {
    let b = &t.bindings;
    let mut resources = Vec::new();
    let mut slot = |resource_type, slot, size_bytes, name| {
        resources.push(ResourceLocation {
            resource_type,
            space: 0,
            slot,
            top_level_offset: u32::MAX,
            size_bytes,
            name,
        })
    };
    if b.constant_bytes() != 0 {
        slot(
            ResourceType::Cbv,
            sm::CONSTANT_BUFFER as u32,
            b.constant_bytes() as u64,
            "constants".into(),
        );
    }
    let mut samplers = Vec::new();
    for s in &b.samplers {
        let n = u32::from(s.register);
        slot(ResourceType::Srv, n, 0, format!("texture{n}"));
        slot(ResourceType::Sampler, n, 0, format!("sampler{n}"));
        samplers.push(format!(
            r#"{{"register":{n},"texture":{n},"sampler":{n},"dimension":"{:?}"}}"#,
            s.dimension
        ));
    }
    // Only closed enums, booleans and numeric fields are interpolated here.
    let json = format!(
        concat!(
            r#"{{"binding_abi":"sm13-v{}","stage_key":"{:032x}","profile":"{}","constant_buffer":{},"constant_bytes":{},"first_vertex_buffer":{},"#,
            r#""floats":{:?},"ints":{:?},"bools":{:?},"relative_floats":{},"samplers":[{}],"inputs":[{}],"outputs":[{}],"#,
            r#""discards":{},"uses_derivatives":{},"optimize":{},"instructions":{},"eliminated_words":{:?}}}"#
        ),
        sm::ABI_VERSION,
        stage_key,
        t.version,
        sm::CONSTANT_BUFFER,
        b.constant_bytes(),
        sm::FIRST_VERTEX_BUFFER,
        b.floats,
        b.ints,
        b.bools,
        b.relative_floats,
        samplers.join(","),
        io(&t.inputs),
        io(&t.outputs),
        t.discards,
        t.uses_derivatives,
        optimize,
        t.instructions,
        t.eliminated,
    );
    ShaderReflection {
        stage: t.version.stage,
        function_name: t.entry_point.into(),
        resources,
        needs_function_constants: false,
        function_constants: vec![],
        info: StageInfo::None,
        json,
    }
}
