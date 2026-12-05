use super::super::{emit_json, usage_err, ArgCursor};
use anyhow::Result;
use port_factory::{
    gpu_shaders::merge::{captures, Stream},
    json_output::{exit_codes, JsonEnvelope, JsonObj, JsonValue},
};

const NAME: &str = "shader-merge";
const HELP: &str = "usage: port-factory shader-merge [--shader-manifest DIR]... [--pso-manifest DIR]... --out NEW_DIR [--json]
Combine closed recorder directories in input order. Supply at least one stream.
The new directory contains shaders and/or pso. Each retains the first occurrence
of every distinct key and the verified blobs it references. A missing blob can
come from another input of the same kind. No shaders or pipelines are compiled.";

fn stream(s: &Stream) -> JsonValue {
    JsonObj::new()
        .str("file", s.file.display().to_string())
        .str("sha256", &s.sha256)
        .usize("records", s.records)
        .build()
}

pub fn merge(args: &[String]) -> Result<i32> {
    if let Some(code) = super::help(args, NAME, HELP) {
        return Ok(code);
    }
    let mut cur = ArgCursor::new(args);
    let (mut shaders, mut pipelines) = (Vec::new(), Vec::new());
    let (mut out, mut json) = (None, false);
    while let Some(flag) = cur.next() {
        let mut dir = || {
            cur.next_opt_value()
                .filter(|v| !v.is_empty())
                .map(std::path::PathBuf::from)
                .ok_or_else(|| usage_err(format!("{flag} requires a directory")))
        };
        match flag {
            "--shader-manifest" => shaders.push(dir()?),
            "--pso-manifest" => pipelines.push(dir()?),
            "--out" if out.is_none() => out = Some(dir()?),
            "--out" => return Err(usage_err("supply --out only once")),
            "--json" => json = true,
            _ => return Err(usage_err(format!("unknown shader-merge option {flag}"))),
        }
    }
    if shaders.is_empty() && pipelines.is_empty() {
        return Err(usage_err(HELP));
    }
    let out = out.ok_or_else(|| usage_err(HELP))?;
    let reports = captures(&shaders, &pipelines, &out)?;
    if json {
        let streams = reports
            .iter()
            .map(|m| {
                JsonObj::new()
                    .val(
                        "inputs",
                        JsonValue::Array(m.inputs.iter().map(stream).collect()),
                    )
                    .val("output", stream(&m.output))
                    .usize("blobs", m.blobs)
                    .build()
            })
            .collect();
        return Ok(emit_json(&JsonEnvelope::ok(
            NAME,
            JsonObj::new()
                .val("streams", JsonValue::Array(streams))
                .build(),
        )));
    }
    for m in reports {
        let total: usize = m.inputs.iter().map(|s| s.records).sum();
        println!(
            "{}  {} records from {} supplied, {} blobs, SHA-256 {}",
            m.output.file.display(),
            m.output.records,
            total,
            m.blobs,
            m.output.sha256
        );
    }
    Ok(exit_codes::OK)
}
