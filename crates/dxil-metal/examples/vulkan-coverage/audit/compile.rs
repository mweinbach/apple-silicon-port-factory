use super::{
    device::{Device, Functions, Interface},
    input::{sha256, Binary, EntryPoint},
    programs::{self, Programs},
    report::{Check, Entry, Module, Status},
    validator::Validator,
};
use dxil_metal::{
    spirv_metal::{self as sm, MetalTarget, MetalToolchain, ShaderOptions, ShaderSource},
    vulkan_shader::{self as vk, Failure},
    Error, ErrorCode, ShaderProducer, ShaderStage,
};
use serde_json::{json, Value};

pub struct Audit<'a> {
    pub validator: Option<&'a Validator>,
    pub target: Option<MetalTarget>,
    pub tools: Option<&'a MetalToolchain>,
    pub device: Option<&'a Device>,
    pub functions: Functions,
    pub programs: Programs,
}

impl Audit<'_> {
    pub fn inspect(&mut self, digest: &str, bytes: &[u8]) -> Module {
        let binary = Binary::read(bytes);
        let original = self
            .validator
            .map_or_else(Check::default, |val| val.validate(bytes));
        let declarations = if !binary.problems.is_empty() {
            let status = if original.status == Status::Invalid {
                Status::Invalid
            } else {
                Status::Error
            };
            Check::new(status, binary.problems.join(", "))
        } else if original.status == Status::Passed {
            // The inventory scanner keeps IDs and can recover declarations
            // from broken files. Only feed validated, matching declarations
            // to the same program API used by the offline exporter.
            match vk::program::entries(&binary.words) {
                Ok(points)
                    if points
                        .iter()
                        .map(|(m, n)| (m.map(|v| v as u32), n))
                        .eq(binary.points.iter().map(|p| (p.execution_model, &p.name))) =>
                {
                    Check::passed()
                }
                Ok(_) => Check::error("program entry inventory disagrees with declarations"),
                Err(e) => programs::failure(e),
            }
        } else {
            Check::passed()
        }
        .with(json!({
            "big_endian": binary.big_endian,
            "version": sm::SpirvHeader::parse(bytes).map(|h| h.version_string()),
        }));
        let validated = self
            .validator
            .filter(|_| original.status == Status::Passed && declarations.status == Status::Passed);
        let mut entries = Vec::new();
        for (index, point) in binary.points.iter().enumerate() {
            let mut row = Entry {
                point: point.clone(),
                ..Entry::default()
            };
            if let Some(validator) = validated {
                // These are independent consumers of the validated original.
                let stage = point.stage();
                row.optimized_spirv = match stage {
                    Some(stage) => optimize(validator, &binary, point, stage),
                    None => Check::unsupported(format!("no optimizer stage for {}", point.model)),
                };
                if !point.ordinary() {
                    row.msl =
                        Check::new(Status::NotRun, "see program results for this declaration");
                } else if let (Some(stage), Some(target)) = (stage, self.target) {
                    objc2::rc::autoreleasepool(|_| {
                        self.translate((digest.to_owned(), index), bytes, stage, target, &mut row)
                    });
                }
            } else if declarations.status == Status::Unsupported {
                row.optimized_spirv = Check::unsupported(&declarations.detail);
                row.msl = Check::unsupported(&declarations.detail);
            }
            entries.push(row);
        }
        if validated.is_some() {
            self.programs.retain(digest, binary);
        }
        Module {
            sha256: digest.into(),
            bytes: bytes.len(),
            paths: vec![],
            original,
            declarations,
            entries,
        }
    }

    fn translate(
        &mut self,
        key: (String, usize),
        bytes: &[u8],
        stage: ShaderStage,
        target: MetalTarget,
        row: &mut Entry,
    ) {
        let mut options = ShaderOptions {
            entry_point: Some(row.point.name.clone()),
            stage: Some(stage),
            ..Default::default()
        };
        let source = ShaderSource::Spirv(bytes);
        let prepared = sm::prepare(source, &options).and_then(|p| {
            if stage == ShaderStage::Vertex && super::interface::has_point_size(p.module()) {
                options.point_size = true;
                sm::prepare(source, &options)
            } else {
                Ok(p)
            }
        });
        let prepared = match prepared {
            Ok(p) => p,
            Err(e) => {
                row.msl = rejection("prepare", e);
                return;
            }
        };
        let shader = match prepared.emit_vulkan(&options.bindings, target.msl) {
            Ok(t) => t,
            Err(e) => {
                row.msl = rejection("emit_vulkan", e);
                return;
            }
        };
        let t = shader.translation();
        if t.stage != stage
            || t.entry_point_name != row.point.name
            || t.msl_source.is_empty()
            || t.metal_function_name.is_empty()
            || t.reflection.stage != stage
            || t.reflection.function_name != t.metal_function_name
        {
            row.msl = Check::error("translation identity mismatch");
            return;
        }
        let reflection: Value = match serde_json::from_str(&t.reflection.json) {
            Ok(v) => v,
            Err(e) => {
                row.msl = Check::error(format!("bad reflection: {e}"));
                return;
            }
        };
        if reflection["point_size"] != options.point_size
            || reflection
                .get("requirements")
                .cloned()
                .unwrap_or_else(|| json!({}))
                != json!(shader.requirements())
        {
            row.msl = Check::error("reflection lost point-size mode or host requirements");
            return;
        }
        let hash = sha256(t.msl_source.as_bytes());
        row.msl = Check::passed().with(json!({
            "request_key": format!("{:032x}", shader.request_key()),
            "sha256": hash, "bytes": t.msl_source.len(),
            "metal_entry": t.metal_function_name, "reflection": reflection,
        }));
        let Some(tools) = self.tools else { return };
        // Force a real Apple build for each unique (module, entry). No fallback
        // compiler or project artifact cache participates in this path.
        let lib = match shader.compile(tools) {
            Ok(lib) => lib,
            Err(e) => {
                row.metallib = Check::error(e);
                return;
            }
        };
        if lib.producer != ShaderProducer::Naga
            || lib.stage != stage
            || lib.function_name != t.metal_function_name
            || shader.key(tools) != Ok(lib.key)
        {
            row.metallib = Check::error("library identity mismatch");
            return;
        }
        if let Err(e) = target.check_deployment(&lib.metallib) {
            row.metallib = Check::error(e);
            return;
        }
        let hash = sha256(&lib.metallib);
        row.metallib = Check::passed().with(json!({
            "artifact_key": format!("{:032x}", lib.key), "producer": lib.producer.as_str(),
            "sha256": hash, "bytes": lib.metallib.len(),
        }));
        let Some(device) = self.device else { return };
        let interface =
            Interface::reflect(prepared.module(), shader.bindings(), shader.requirements());
        match device.resolve(&lib, interface) {
            Ok(function) => {
                row.device_function = Check::passed().with(json!({
                    "metal_entry": lib.function_name, "stage": format!("{stage:?}"),
                }));
                self.functions.insert(key, function);
            }
            Err(e) => row.device_function = Check::error(e),
        }
    }
}

// Only the external validator classifies original validity. A disagreement
// after validation is a compiler error unless the frontend explicitly declines.
fn rejection(phase: &str, e: Error) -> Check {
    let status = match e {
        Error::Unsupported(_)
        | Error::Convert {
            code: ErrorCode::UnsupportedInstruction,
            ..
        } => Status::Unsupported,
        _ => Status::Error,
    };
    Check::new(status, format!("{phase}: {e}"))
}

fn optimize(val: &Validator, input: &Binary, point: &EntryPoint, stage: ShaderStage) -> Check {
    let result = match vk::optimize_spirv(&input.words, stage, &point.name) {
        Ok(output) => output,
        Err(e @ Failure::Unsupported(_)) => return Check::unsupported(e),
        Err(e) => return Check::error(e),
    };
    let bytes = input.encode(&result.words);
    let changed = input.words != result.words;
    let hash = sha256(&bytes);
    let validation = val.validate(&bytes);
    let output = Binary::read(&bytes);
    let check = if validation.status != Status::Passed {
        Check::error(format!(
            "optimized module failed revalidation: {}",
            validation.detail
        ))
    } else if !output.problems.is_empty() || output.points != input.points {
        Check::error("optimizer damaged or changed entry declarations")
    } else if changed != (result.rewrites != 0) {
        Check::error("optimizer rewrite count disagrees with actual byte changes")
    } else {
        Check::passed()
    };
    check.with(json!({
        "changed": changed, "rewrites": result.rewrites,
        "sha256": hash, "bytes": bytes.len(), "validation": validation,
    }))
}
