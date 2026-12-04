//! SM1–3 has a stage-local register file and independent texture/sampler slots.
//! Preserve that ABI in native metadata, without inventing a D3D12 root.

use super::*;
use crate::{native_sm13 as sm, ResourceLocation, ResourceType};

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

fn reflect(t: &sm::Translation, stage_key: u128, optimize: bool) -> ShaderReflection {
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

pub(super) fn process(
    bytes: &[u8],
    opts: &OfflineOptions<'_>,
    target: Option<MetalTarget>,
) -> Result<OfflineShader, Error> {
    let t = sm::translate_with_options(bytes, opts.shader.optimize).map_err(|e| match e.kind {
        sm::ErrorKind::Invalid => invalid(e.to_string()),
        sm::ErrorKind::Unsupported => Error::Unsupported(e.to_string()),
    })?;
    check_selection(&opts.shader, t.entry_point, t.version.stage)?;
    let stage_key = t.stage_key(bytes);
    let reflection = reflect(&t, stage_key, opts.shader.optimize);
    let target = match target {
        Some(t) => t,
        None => native::native_target()?,
    };
    let producer = ShaderProducer::NativeSm13;
    let (action, product, toolchain) = if opts.msl_only {
        (
            OfflineAction::Translate,
            ShaderProduct::Source {
                producer,
                reflection,
            },
            None,
        )
    } else {
        let tools = MetalToolchain::discover(target)?;
        let key = KeyHasher::new("port-factory/sm13-library/v1")
            .bytes(env!("PORT_SHADER_BUILD").as_bytes())
            .u128(stage_key)
            .bytes(reflection.json.as_bytes())
            .u128(tools.key(&t.msl))
            .finish();
        let lib = library(producer, reflection, tools.compile(&t.msl)?, key);
        (
            OfflineAction::Compile,
            ShaderProduct::Library(lib),
            Some(tools.identity().to_owned()),
        )
    };
    Ok(OfflineShader {
        source_format: Format::D3dTokensSm1_3,
        source_entry: None,
        action,
        product,
        msl_source: Some(t.msl),
        direct: None,
        toolchain,
        requested_target: Some(target),
    })
}
