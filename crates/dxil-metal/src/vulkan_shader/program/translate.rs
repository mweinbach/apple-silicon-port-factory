use super::{
    check_interface, check_names, entries, group, ExecutionModel, Failure, Function, FunctionKind,
    Stage, Translation,
};
use crate::{spirv_metal as sm, ShaderStage};

/// Translate an ordered set of Vulkan-validated SPIR-V entries. The result
/// names its required host interface. Always pass the whole set to the backend
/// so that no companion stage can be silently omitted.
pub fn translate(stages: &[Stage<'_>]) -> Result<Translation, Failure> {
    translate_with_records(stages, None)
}

pub(super) fn translate_with_records(
    stages: &[Stage<'_>],
    records: Option<&super::ray::Groups>,
) -> Result<Translation, Failure> {
    for stage in stages {
        group::check_constants(stage.specialization)?;
        if !entries(stage.words)?
            .iter()
            .any(|(m, name)| *m == stage.model && name == stage.entry)
        {
            return Err(Failure::Invalid(format!(
                "missing {:?} entry {:?}",
                stage.model, stage.entry
            )));
        }
    }
    let model = group::select(stages.iter().map(|s| s.model))?;
    let result = match (model, stages) {
        (None, _) => super::tensor::translate(stages),
        (
            Some(
                ExecutionModel::RayGenerationKHR
                | ExecutionModel::MissKHR
                | ExecutionModel::ClosestHitKHR
                | ExecutionModel::AnyHitKHR
                | ExecutionModel::IntersectionKHR
                | ExecutionModel::CallableKHR,
            ),
            _,
        ) => match records {
            Some(groups) => super::ray::translate_groups(stages, groups),
            None => super::ray::translate(stages),
        },
        (Some(ExecutionModel::TaskEXT | ExecutionModel::MeshEXT), _) => {
            super::mesh::translate(stages)
        }
        (Some(ExecutionModel::TessellationControl | ExecutionModel::TessellationEvaluation), _) => {
            super::tessellation::translate(stages)
        }
        (Some(ExecutionModel::Geometry), _) => super::geometry::translate(stages),
        (Some(ExecutionModel::GLCompute), [s]) => {
            ordinary(s, ShaderStage::Compute, FunctionKind::Kernel)
        }
        (Some(ExecutionModel::Vertex), [s]) => {
            ordinary(s, ShaderStage::Vertex, FunctionKind::Vertex)
        }
        (Some(ExecutionModel::Fragment), [s]) => {
            ordinary(s, ShaderStage::Fragment, FunctionKind::Fragment)
        }
        _ => Err(Failure::Unsupported(format!(
            "program for {model:?} with {} stages",
            stages.len()
        ))),
    }?;
    if result.msl.trim().is_empty() {
        return Err(Failure::Compiler("empty Metal program".into()));
    }
    check_names(&result.functions)?;
    check_interface(&result.interface)?;
    Ok(result)
}

fn convert(error: crate::Error) -> Failure {
    match error {
        crate::Error::Unsupported(s) => Failure::Unsupported(s),
        crate::Error::InvalidInput(s) => Failure::Invalid(s),
        e => Failure::Compiler(e.to_string()),
    }
}

/// Prepare an offline vertex, fragment or compute entry without a live pipeline.
/// Preserve a declared point size output. Callers linking the result must choose
/// a compatible primitive topology. Live pipelines supply their own draw state.
pub fn prepare_ordinary<'a>(
    source: &'a [u8],
    options: &sm::ShaderOptions,
) -> Result<sm::PreparedShader<'a>, crate::Error> {
    Ok(sm::prepare(sm::ShaderSource::Spirv(source), options)?.preserve_point_size())
}

fn ordinary(
    input: &Stage<'_>,
    stage: ShaderStage,
    kind: FunctionKind,
) -> Result<Translation, Failure> {
    let bytes: Vec<_> = input.words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let options = sm::ShaderOptions {
        entry_point: Some(input.entry.to_owned()),
        stage: Some(stage),
        constants: constants(input)?,
        ..Default::default()
    };
    let shader = prepare_ordinary(&bytes, &options)
        .map_err(convert)?
        .emit_vulkan(&options.bindings, sm::MetalTarget::macos(26, 0).msl)
        .map_err(convert)?;
    let translation = shader.translation();
    let reflection: serde_json::Value = serde_json::from_str(&translation.reflection.json)
        .map_err(|e| Failure::Compiler(format!("SPIR-V reflection: {e}")))?;
    Ok(Translation {
        msl: translation.msl_source.clone(),
        functions: vec![Function {
            name: translation.metal_function_name.clone(),
            kind,
        }],
        interface: serde_json::json!({"schema":"vulkan-stage/v1","reflection":reflection}),
    })
}

// Interpret raw four-byte specialization payloads in the original type.
// Naga accepts numbers, so reject values that cannot round trip through f64.
fn constants(input: &Stage<'_>) -> Result<std::collections::BTreeMap<String, f64>, Failure> {
    use spirv::{Decoration, Op};
    use std::collections::{BTreeMap, HashMap};
    let mut out = BTreeMap::new();
    if input.specialization.is_empty() {
        return Ok(out);
    }
    let mut types = HashMap::new();
    let mut results = HashMap::new();
    let mut targets = HashMap::new();
    let instructions = super::super::instructions(input.words)?;
    for inst in &instructions {
        match (inst.op, inst.args()) {
            (Some(op @ (Op::TypeBool | Op::TypeInt | Op::TypeFloat)), [id, tail @ ..]) => {
                types.insert(*id, (op, tail));
            }
            (
                Some(Op::SpecConstant | Op::SpecConstantTrue | Op::SpecConstantFalse),
                [ty, id, ..],
            ) => {
                results.insert(*id, *ty);
            }
            (Some(Op::Decorate), [target, d, id]) if *d == Decoration::SpecId as u32 => {
                if targets.insert(*id, *target).is_some() {
                    return Err(Failure::Unsupported(format!("shared SpecId {id}")));
                }
            }
            _ => (),
        }
    }
    for &(id, bits) in input.specialization {
        let ty = targets
            .get(&id)
            .and_then(|target| results.get(target))
            .and_then(|ty| types.get(ty));
        let n = match ty {
            Some((Op::TypeBool, [])) if bits <= 1 => f64::from(bits),
            Some((Op::TypeInt, [32, 0])) => f64::from(bits),
            Some((Op::TypeInt, [32, 1])) => f64::from(bits as i32),
            Some((Op::TypeFloat, [32])) if f32::from_bits(bits).is_finite() => {
                f64::from(f32::from_bits(bits))
            }
            _ => {
                return Err(Failure::Unsupported(format!(
                    "cannot represent SpecId {id} payload {bits:#010x}"
                )))
            }
        };
        out.insert(id.to_string(), n);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_the_exact_requested_program() {
        let bytes = sm::sample_vulkan_compute_spirv();
        let words: Vec<_> = bytes
            .chunks_exact(4)
            .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
            .collect();
        let stage = Stage {
            words: &words,
            entry: "main",
            model: Some(ExecutionModel::GLCompute),
            specialization: &[],
        };
        let output = translate(&[stage]).unwrap();
        assert_eq!(output.functions[0].kind, FunctionKind::Kernel);
        assert_eq!(
            output.interface["reflection"]["workgroup_size"],
            serde_json::json!([64, 1, 1])
        );
        assert!(matches!(translate(&[]), Err(Failure::Invalid(_))));
        assert!(translate(&[stage, stage]).is_err());
        for wrong in [
            Stage {
                model: None,
                ..stage
            },
            Stage {
                entry: "other",
                ..stage
            },
            Stage {
                specialization: &[(1, 2)],
                ..stage
            },
        ] {
            assert!(translate(&[wrong]).is_err());
        }
    }
}
