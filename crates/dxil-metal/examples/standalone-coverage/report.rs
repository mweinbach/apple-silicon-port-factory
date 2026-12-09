use dxil_metal::{
    air_tbuf::sha256,
    manifest::{ManifestEntry, ManifestFrame},
    native::SourceNote,
    CacheStats, CompileOptions,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

pub const SCOPE: &str = "standalone_stage";

pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(out, "{b:02x}").unwrap();
    }
    out
}
pub fn digest(bytes: &[u8]) -> String {
    hex(&sha256(bytes))
}
pub fn key(h: u128) -> String {
    format!("{h:032x}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Translate,
    Metallib,
    CacheOnly,
}

#[derive(Clone, Serialize)]
pub struct Loss {
    pub phase: &'static str,
    pub reason: String,
}

#[derive(Clone, Serialize, Default)]
pub struct Outcome {
    pub translation: Option<Translation>,
    pub artifact: Option<Artifact>,
    pub loaded_as: Option<&'static str>,
    pub loss: Option<Loss>,
}

#[derive(Clone, Serialize)]
pub struct Translation {
    pub producer: &'static str,
    pub source_entry: String,
    pub metal_entry: String,
    pub stage: String,
    pub msl_sha256: String,
    pub source_notes: Vec<SourceNote>,
    pub required_ordered_link: Option<OrderedLink>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderedLink {
    vertex_entry: String,
    #[serde(flatten)]
    inputs: dxil_metal::OrderedFragmentInputs,
}

pub fn ordered_link(info: &dxil_metal::StageInfo) -> Option<OrderedLink> {
    info.standalone_ordered_inputs().map(|inputs| OrderedLink {
        vertex_entry: dxil_metal::native_dxil::ORDERED_VERTEX_ENTRY.into(),
        inputs,
    })
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub key: String,
    pub producer: String,
    pub stage: String,
    pub metal_entry: String,
    pub metallib_sha256: String,
    pub aw2s_sha256: String,
    pub required_ordered_link: Option<OrderedLink>,
}

#[derive(Serialize)]
pub struct Row {
    pub index: usize,
    pub offset: usize,
    pub framed_bytes: usize,
    pub frame_hash: String,
    pub request: Option<Request>,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Serialize)]
pub struct Request {
    pub kind: String,
    pub recorded_key: String,
    pub recorded_revision: Option<&'static str>,
    pub request_key: Option<String>,
    pub input_hash: String,
    pub input_sha256: Option<String>,
    pub profile: Option<String>,
    pub root_hash: Option<String>,
    pub local_root_hash: Option<String>,
    pub entry: Option<String>,
    pub expected_stage: Option<String>,
    pub options: usize,
}

impl Row {
    pub fn new(index: usize, frame: &ManifestFrame) -> Self {
        Self {
            index,
            offset: frame.offset,
            framed_bytes: frame.bytes,
            frame_hash: key(frame.hash),
            request: None,
            outcome: Outcome::default(),
        }
    }

    pub fn fail(&mut self, phase: &'static str, e: impl ToString) {
        self.outcome.loss = Some(Loss {
            phase,
            reason: e.to_string(),
        });
    }
}

impl Request {
    pub fn new(e: &ManifestEntry, options: usize) -> Self {
        Self {
            kind: format!("{:?}", e.kind),
            recorded_key: key(e.key),
            recorded_revision: None,
            request_key: None,
            input_hash: key(e.dxil_hash),
            input_sha256: None,
            profile: None,
            root_hash: e.root_signature.map(key),
            local_root_hash: e.local_root_signature.map(key),
            entry: e.entry_point.clone(),
            expected_stage: e.expected_stage.map(|s| format!("{s:?}")),
            options,
        }
    }
}

// The frame offset and digest identify the exact wire encoding, even for a
// future option the reader rejects. Keep common D3D settings queryable in JSON.
pub fn options(o: &CompileOptions) -> Value {
    let projection = o.native_fragment.map(|p| {
        json!({
            "colors": p.colors.map(|c| c.map(|t| json!({
                "component": format!("{:?}", t.component), "mask": t.mask, "width": t.width,
            }))),
            "blend_alpha_only": p.blend_alpha_only,
            "r32_uint": p.r32_uint,
        })
    });
    let ray_tracing = o.ray_tracing.map(|r| {
        json!({
            "max_attribute_size_in_bytes": r.max_attribute_size_in_bytes,
            "pipeline_flags": r.pipeline_flags,
            "closest_hit_intrinsics": r.closest_hit_intrinsics,
            "miss_intrinsics": r.miss_intrinsics,
            "any_hit_intrinsics": r.any_hit_intrinsics,
            "callable_intrinsics": r.callable_intrinsics,
            "max_recursive_depth": r.max_recursive_depth,
            "ray_generation_mode": r.ray_generation_mode,
            "intersection_function_mode": r.intersection_function_mode,
            "intersection_function_groups": r.intersection_function_groups,
            "direct_state_access": r.direct_state_access,
        })
    });
    json!({
        "min_gpu_family": o.min_gpu_family as u32,
        "min_macos": o.min_macos,
        "compatibility_flags": o.compatibility_flags,
        "validation_flags": o.validation_flags,
        "stage_in_mode": format!("{:?}", o.stage_in_mode),
        "input_topology": o.input_topology.map(|t| format!("{t:?}")),
        "geometry_tessellation_emulation": o.geometry_tessellation_emulation,
        "dual_source_blending": format!("{:?}", o.dual_source_blending),
        "depth_feedback": format!("{:?}", o.depth_feedback),
        "int_rt_mask": o.int_rt_mask,
        "native_fragment": projection,
        "native_ordered_routing": o.native_ordered_routing,
        "sample_mask": o.sample_mask,
        "metal_function_name": o.metal_function_name,
        "ray_tracing": ray_tracing,
        "hit_group_type": o.hit_group_type,
        "ignore_debug_info": o.ignore_debug_info,
        "ignore_embedded_root_signature": o.ignore_embedded_root_signature,
        "function_constant_space": o.function_constant_space,
        "framebuffer_fetch_space": o.framebuffer_fetch_space,
    })
}

#[derive(Serialize)]
pub struct Report {
    pub schema: u32,
    pub scope: &'static str,
    pub phase: Phase,
    pub records_sha256: String,
    pub target: String,
    pub namespace: Option<String>,
    pub device: Option<String>,
    pub complete: bool,
    pub summary: Summary,
    pub cache: Option<Value>,
    pub errors: Vec<String>,
    pub options: Vec<Value>,
    pub requests: Vec<Row>,
}

#[derive(Default, Serialize)]
pub struct Summary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub msl_reuse: Option<dxil_metal::cache::MslReuseStats>,
    records: usize,
    distinct_recorded_keys: usize,
    distinct_request_keys: usize,
    distinct_inputs: usize,
    translated: usize,
    with_source_notes: usize,
    requests_by_note: BTreeMap<&'static str, usize>,
    requires_ordered_vertex: usize,
    artifacts: usize,
    distinct_artifacts: usize,
    requests_by_loaded_function: BTreeMap<&'static str, usize>,
    passed: usize,
    failed: usize,
    losses: BTreeMap<&'static str, usize>,
}

impl Report {
    pub fn finish(&mut self, stats: Option<CacheStats>) {
        let s = &mut self.summary;
        let (mut recorded, mut current, mut inputs, mut artifacts) = (
            BTreeSet::new(),
            BTreeSet::new(),
            BTreeSet::new(),
            BTreeSet::new(),
        );
        for row in &self.requests {
            s.records += 1;
            if let Some(r) = &row.request {
                recorded.insert(&r.recorded_key);
                inputs.insert(&r.input_hash);
                current.extend(r.request_key.iter());
            }
            let result = &row.outcome;
            if result
                .translation
                .as_ref()
                .is_some_and(|t| t.required_ordered_link.is_some())
                || result
                    .artifact
                    .as_ref()
                    .is_some_and(|a| a.required_ordered_link.is_some())
            {
                s.requires_ordered_vertex += 1;
            }
            if let Some(t) = &result.translation {
                s.translated += 1;
                s.with_source_notes += usize::from(!t.source_notes.is_empty());
                for kind in t
                    .source_notes
                    .iter()
                    .map(SourceNote::kind)
                    .collect::<BTreeSet<_>>()
                {
                    *s.requests_by_note.entry(kind).or_default() += 1;
                }
            }
            if let Some(a) = &result.artifact {
                s.artifacts += 1;
                artifacts.insert(&a.key);
            }
            if let Some(kind) = result.loaded_as {
                *s.requests_by_loaded_function.entry(kind).or_default() += 1;
            }
            if let Some(e) = &result.loss {
                *s.losses.entry(e.phase).or_default() += 1;
            } else if match self.phase {
                Phase::Translate => result.translation.is_some(),
                Phase::Metallib | Phase::CacheOnly => {
                    (self.phase == Phase::CacheOnly || result.translation.is_some())
                        && result.artifact.is_some()
                        && (self.device.is_none() || result.loaded_as.is_some())
                }
            } {
                s.passed += 1;
            }
        }
        s.distinct_recorded_keys = recorded.len();
        s.distinct_request_keys = current.len();
        s.distinct_inputs = inputs.len();
        s.distinct_artifacts = artifacts.len();
        s.failed = s.records - s.passed;
        if s.records == 0 {
            self.errors.push("empty records.aw2m".into());
        }
        if let Some(c) = stats {
            self.cache = Some(
                json!({"compiles":c.compiles,"compile_failures":c.compile_failures,
                "disk_hits":c.disk_hits,"memory_hits":c.memory_hits,"disk_errors":c.disk_errors,
                "stage_reuses":c.stage_reuses,"native_probes":c.native_probes,"negative_hits":c.negative_hits,
                "disk_bytes_read":c.disk_bytes_read,"disk_bytes_written":c.disk_bytes_written}),
            );
            if c.disk_errors != 0 || c.compile_failures != 0 {
                self.errors.push("cache I/O or compilation errors".into());
            }
            if self.phase == Phase::CacheOnly
                && (c.compiles != 0
                    || c.memory_hits != 0
                    || c.stage_reuses != 0
                    || c.native_probes != 0
                    || c.negative_hits != 0
                    || c.disk_bytes_written != 0
                    || c.disk_hits != s.artifacts as u64)
            {
                self.errors
                    .push("each verified request must hit disk with zero builds and writes".into());
            }
            if self.phase == Phase::Metallib && c.compiles != s.distinct_artifacts as u64 {
                self.errors
                    .push("expected one fresh compile per distinct artifact".into());
            }
        }
        self.complete = self.errors.is_empty() && s.failed == 0;
    }

    pub fn print(&self) {
        eprintln!("{:?} {}/{} records passed, {} distinct current requests, {} artifacts, {} records with source notes",
            self.phase,self.summary.passed,self.summary.records,self.summary.distinct_request_keys,
            self.summary.distinct_artifacts,self.summary.with_source_notes);
        if let Some(ns) = &self.namespace {
            eprintln!("namespace {ns}");
        }
        for (phase, count) in &self.summary.losses {
            eprintln!("{phase} losses {count}");
        }
        for e in &self.errors {
            eprintln!("{e}");
        }
    }
}

// A prior *build* identifies the exact bytes to reopen, including reflection,
// bindings and key. Playback never re-imports the source to guess those bytes.
#[derive(Deserialize)]
pub struct Baseline {
    schema: u32,
    scope: String,
    phase: Phase,
    complete: bool,
    target: String,
    records_sha256: String,
    namespace: String,
    requests: Vec<Expected>,
}

#[derive(Deserialize)]
struct Expected {
    index: usize,
    frame_hash: String,
    artifact: Option<Artifact>,
    loaded_as: Option<String>,
    loss: Option<Value>,
}

impl Baseline {
    pub fn load(
        bytes: &[u8],
        digest: &str,
        ns: Option<&str>,
        target: &str,
        len: usize,
    ) -> Result<Self, String> {
        let b: Self =
            serde_json::from_slice(bytes).map_err(|e| format!("invalid build report: {e}"))?;
        if b.schema != 1
            || b.scope != SCOPE
            || b.phase != Phase::Metallib
            || !b.complete
            || b.target != target
            || b.records_sha256 != digest
            || Some(b.namespace.as_str()) != ns
            || b.requests.len() != len
        {
            return Err(
                "need a complete build for this inventory, target and native namespace".into(),
            );
        }
        Ok(b)
    }

    pub fn loaded_as(&self, index: usize) -> Option<&str> {
        self.requests[index].loaded_as.as_deref()
    }

    pub fn check(&self, row: &Row, artifact: &Artifact) -> Result<(), String> {
        let e = &self.requests[row.index];
        if e.index != row.index
            || e.frame_hash != row.frame_hash
            || e.loss.is_some()
            || e.artifact.as_ref() != Some(artifact)
        {
            return Err("disk result differs from the verified build record".into());
        }
        Ok(())
    }
}
