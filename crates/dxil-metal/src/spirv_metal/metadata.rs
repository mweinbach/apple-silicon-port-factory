//! Persist the direct-slot ABI in the existing reflection payload. This is
//! native metadata. It cannot be passed to MSC stage-in synthesis.

mod interface;

use std::fmt::Write;

use super::{
    map_naga_stage, BindingPlan, ImageClass, MetalBindingType, MslCompileOptions,
    OptimizationReport, ResourceAccess, ShaderOptions, ShaderSource, StorageAccess,
};

const PRODUCER: &str = "naga-30.0.1";
const BINDING_ABI: &str = "direct-metal-v1";

fn string(value: &str) -> String {
    let mut s = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            '\0'..='\x1f' => write!(s, "\\u{:04x}", c as u32).unwrap(),
            _ => s.push(c),
        }
    }
    s.push('"');
    s
}

fn slot(n: Option<u8>) -> String {
    n.map_or_else(|| "null".to_owned(), |v| v.to_string())
}

fn binding_type(json: &mut String, ty: MetalBindingType, formatless: bool) -> std::fmt::Result {
    match ty {
        MetalBindingType::Buffer => Ok(()),
        MetalBindingType::Sampler { comparison } => write!(json, r#","comparison":{comparison}"#),
        MetalBindingType::Texture {
            dimension,
            arrayed,
            class,
        } => {
            write!(json, r#","dimension":"{dimension:?}","arrayed":{arrayed}"#)?;
            match class {
                ImageClass::Sampled { kind, multi } => write!(
                    json,
                    r#","image":"sampled","sample_type":"{kind:?}","multisampled":{multi}"#
                ),
                ImageClass::Depth { multi } => {
                    write!(json, r#","image":"depth","multisampled":{multi}"#)
                }
                ImageClass::Storage { format, access } if formatless => {
                    let scalar = match format {
                        naga::StorageFormat::Rgba32Float => "Float",
                        naga::StorageFormat::Rgba32Sint => "Sint",
                        naga::StorageFormat::Rgba32Uint => "Uint",
                        _ => unreachable!("formatless scalar verified at emission"),
                    };
                    write!(
                        json,
                        r#","image":"storage","format":null,"sample_type":"{scalar}","loadable":{},"storable":{},"atomic_capable":{}"#,
                        access.contains(StorageAccess::LOAD),
                        access.contains(StorageAccess::STORE),
                        access.contains(StorageAccess::ATOMIC)
                    )
                }
                ImageClass::Storage { format, access } => write!(
                    json,
                    r#","image":"storage","format":"{format:?}","loadable":{},"storable":{},"atomic_capable":{}"#,
                    access.contains(StorageAccess::LOAD),
                    access.contains(StorageAccess::STORE),
                    access.contains(StorageAccess::ATOMIC)
                ),
                ImageClass::External => unreachable!("external textures fail direct layout"),
            }
        }
    }
}

pub(super) fn add_producer(json: &mut String, toolchain: &str, request_key: u128) {
    debug_assert!(json.ends_with('}'));
    json.pop();
    write!(
        json,
        r#","request_key":"{request_key:032x}","toolchain":{}}}"#,
        string(toolchain)
    )
    .unwrap();
}

pub(super) struct Entry<'a> {
    pub frozen: &'a [super::spv::Frozen],
    pub notes: &'a [String],
    pub requirements: &'a std::collections::BTreeMap<String, String>,
    pub zero_initialize_workgroup_memory: bool,
    pub source: ShaderSource<'a>,
    pub module: &'a naga::Module,
    pub ep: &'a naga::EntryPoint,
    pub metal: &'a str,
    pub options: &'a ShaderOptions,
    pub plan: &'a BindingPlan,
    pub spirv_caps: &'a [u32],
    pub report: OptimizationReport,
    pub msl: MslCompileOptions,
}

pub(super) fn reflection(entry: Entry<'_>) -> String {
    let Entry {
        frozen,
        notes,
        requirements,
        zero_initialize_workgroup_memory,
        source,
        module,
        ep,
        metal,
        options,
        plan,
        spirv_caps,
        report,
        msl,
    } = entry;
    let push = plan.push_constants;
    let limits = options.limits;
    let abi = if plan.resources.iter().any(|r| r.descriptor_array.is_some()) {
        "direct-metal-arrays-v1"
    } else {
        BINDING_ABI
    };
    let mut json = format!(
        r#"{{"producer":"{PRODUCER}","binding_abi":"{abi}","source_format":"{}","entry_point":{},"metal_function":{},"stage":"{:?}","workgroup_size":{:?},"resources":{}"#,
        source.kind(),
        string(&ep.name),
        string(metal),
        map_naga_stage(ep.stage),
        ep.workgroup_size,
        plan.resources.len(),
    );
    write!(json,
        r#","has_push_constants":{},"push_constant_size":{},"push_constant_alignment":{},"push_constant_buffer":{},"sizes_buffer":{},"sizes_word_count":{},"bindings":["#,
        push.is_some(), push.map_or(0, |p| p.size), push.map_or(0, |p| p.alignment), slot(push.map(|p| p.buffer)), slot(plan.sizes_buffer), plan.sizes_word_count,
    ).unwrap();
    for (i, r) in plan.resources.iter().enumerate() {
        if i != 0 {
            json.push(',');
        }
        let src = &r.source;
        write!(json,
            r#"{{"set":{},"binding":{},"name":{},"class":"{:?}","metal":"{}","index":{},"min_bytes":{},"alignment":{},"read":{},"write":{},"query":{},"atomic":{}"#,
            src.space, src.slot, string(&src.name), src.resource_type, r.slot.namespace(), r.slot.index(), src.size_bytes, r.alignment,
            r.access.contains(ResourceAccess::READ), r.access.contains(ResourceAccess::WRITE),
            r.access.contains(ResourceAccess::QUERY), r.access.contains(ResourceAccess::ATOMIC),
        ).unwrap();
        if r.combined {
            json.push_str(r#","combined":true"#);
        }
        if r.descriptor_array.is_some() {
            json.push_str(r#","descriptor_array":true"#);
        }
        binding_type(&mut json, r.ty, r.formatless).unwrap();
        if let Some(a) = r.runtime_array {
            write!(
                json,
                r#","size_index":{},"array_offset":{},"array_stride":{}"#,
                a.size_index, a.offset, a.stride
            )
            .unwrap();
        }
        json.push('}');
    }
    json.push_str(r#"],"threadgroup_memory":["#);
    for (i, arg) in plan.threadgroup_memory.iter().enumerate() {
        if i != 0 {
            json.push(',');
        }
        write!(
            json,
            r#"{{"name":{},"index":{},"length":{}}}"#,
            string(&arg.name),
            arg.index,
            arg.length
        )
        .unwrap();
    }
    write!(json,
        r#"],"spirv_capabilities":{spirv_caps:?},"allowed_capabilities":{},"limits":{{"buffers":{},"textures":{},"samplers":{},"threads_per_group":{}}}"#,
        options.effective_capabilities().bits(), limits.buffers, limits.textures, limits.samplers, limits.threads_per_group,
    ).unwrap();
    write!(json,
        r#","bounds":"{:?}","flip_spirv_y":{},"point_size":{},"naga_msl":[{},{}],"standard":{},"rtz":{},"optimize":{}"#,
        options.bounds, options.flip_spirv_y, options.point_size, msl.naga_lang_version.0, msl.naga_lang_version.1, string(msl.std_version), msl.rtz_fp_conversion, options.optimize,
    ).unwrap();
    write!(json,
        r#","passes":{{"branches_folded":{},"functions_removed":{},"globals_removed":{},"expressions_removed":{},"write_only_textures":{}}},"constants":{{"#,
        report.branches_folded, report.functions_removed, report.globals_removed, report.expressions_removed, report.write_only_textures,
    ).unwrap();
    for (i, (k, v)) in options.constants.iter().enumerate() {
        if i != 0 {
            json.push(',');
        }
        // Nonfinite values were rejected. Debug preserves signed zero and round-trips f64.
        write!(json, "{}:{v:?}", string(k)).unwrap();
    }
    json.push('}');
    if matches!(source, ShaderSource::Spirv(_)) {
        write!(
            json,
            r#","ir_interface":{}"#,
            interface::describe(module, ep, !requirements.is_empty())
        )
        .unwrap();
        write!(
            json,
            r#","zero_initialize_workgroup_memory":{zero_initialize_workgroup_memory}"#
        )
        .unwrap();
    }
    if !notes.is_empty() {
        let notes = notes
            .iter()
            .map(|s| string(s))
            .collect::<Vec<_>>()
            .join(",");
        write!(json, r#","import_notes":[{notes}]"#).unwrap();
    }
    if !frozen.is_empty() {
        json.push_str(r#","spirv_specialization":["#);
        for (i, item) in frozen.iter().enumerate() {
            if i != 0 {
                json.push(',');
            }
            write!(
                json,
                r#"{{"result_id":{},"spec_id":{},"scalar":"{:?}","bits":{},"supplied":{}}}"#,
                item.result, item.spec_id, item.scalar, item.bits, item.supplied
            )
            .unwrap();
        }
        json.push(']');
    }
    if !requirements.is_empty() {
        json.push_str(r#","requirements":{"#);
        for (i, (key, value)) in requirements.iter().enumerate() {
            if i != 0 {
                json.push(',');
            }
            write!(json, "{}:{}", string(key), string(value)).unwrap();
        }
        json.push('}');
    }
    json.push('}');
    json
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_metadata_tracks_pinned_naga_and_escapes_names() {
        let lock = include_str!("../../../../Cargo.lock");
        let version = PRODUCER.strip_prefix("naga-").unwrap();
        assert!(lock.contains(&format!("name = \"naga\"\nversion = \"{version}\"")));
        assert_eq!(string("a\"\\\nλ"), r#""a\"\\\u000aλ""#);
    }
}
