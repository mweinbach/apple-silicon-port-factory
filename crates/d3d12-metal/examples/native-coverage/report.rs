use crate::input::{Input, Wire};
use dxil_metal::{
    hash::KeyHasher,
    pso_manifest::{compute_keys_digest, KIND_OPENGL, KIND_RAYTRACING, KIND_SM13, RECORD_VERSION},
    Error,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(into = "String")]
pub struct Key(pub u128);

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}", self.0)
    }
}
impl From<Key> for String {
    fn from(k: Key) -> Self {
        k.to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Input,
    Preflight,
    Translate,
    Metallib,
    Link,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Unsupported,
    Invalid,
    Error,
}

#[derive(Clone, Debug, Serialize)]
pub struct Blocker {
    pub category: Category,
    pub phase: Phase,
    pub stage: Option<&'static str>,
    pub reason: String,
    pub detail: String,
}

impl Blocker {
    pub fn new(category: Category, phase: Phase, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        Self {
            category,
            phase,
            stage: None,
            reason: reason(&detail),
            detail,
        }
    }

    pub fn compiler(phase: Phase, error: Error) -> Self {
        let category = match error {
            Error::Unsupported(_) => Category::Unsupported,
            Error::InvalidInput(_) | Error::StageMismatch { .. } => Category::Invalid,
            _ => Category::Error,
        };
        Self::new(category, phase, error.to_string())
    }

    pub fn at(mut self, stage: &'static str) -> Self {
        self.stage = Some(stage);
        self
    }
}

// Group equal declines across instruction locations. Never infer the error
// category from wording. The original diagnostic stays on the stage and recipe.
fn reason(detail: &str) -> String {
    let mut s = detail.lines().next().unwrap_or_default();
    for prefix in [
        "unsupported shader: ",
        "invalid input: ",
        "unsupported native DXIL: ",
        "unsupported native DXBC: ",
        "invalid DXIL request: ",
        "invalid DXBC: ",
        // Both mesh and ordinary draw paths wrap the same Metal link error.
        "mesh render pipeline: metal: ",
        "render pipeline: metal: ",
    ] {
        s = s.strip_prefix(prefix).unwrap_or(s);
    }
    if let Some((location, rest)) = s.split_once(": ") {
        if location.starts_with("block ") && location.contains(" instruction ") {
            s = rest;
        } else if let Some((_, opcode)) = location
            .strip_prefix("word ")
            .and_then(|v| v.split_once(" (opcode "))
        {
            return format!("opcode {} {rest}", opcode.trim_end_matches(')'));
        }
    }
    // A phi value number and its predecessor block are local to one module.
    // Keep semantic numbers such as output slots, resource kinds and masks.
    if let Some((value, block)) = s
        .strip_prefix("possibly live undef for phi %")
        .and_then(|v| v.split_once(" from block "))
    {
        if value.parse::<u32>().is_ok() && block.parse::<u32>().is_ok() {
            return "possibly live undef for phi".into();
        }
    }
    if let Some((block, rest)) = s.strip_prefix("block ").and_then(|v| v.split_once(' ')) {
        if block.parse::<u32>().is_ok() && rest.starts_with("may return incomplete ") {
            return rest.into();
        }
    }
    // Register allocation and masks split otherwise identical layout gaps
    // across many recipes. Keep the semantic, and the full signature in detail.
    if let Some((what, sig)) = s.split_once("SignatureParameter { semantic_name: \"") {
        if let Some((name, _)) = sig.split_once("\", semantic_index: ") {
            return format!("{what}{name}");
        }
    }
    s.into()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    #[default]
    NotRun,
    Passed,
    Failed,
}

#[derive(Clone, Debug, Serialize)]
pub struct Stage {
    pub stage: &'static str,
    #[serde(skip)]
    pub expected_stage: Option<dxil_metal::ShaderStage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub optimize: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_stage_key: Option<Key>,
    pub shader_hash: Key,
    pub profile: Option<String>,
    pub source_entry: Option<String>,
    pub request_key: Option<Key>,
    pub reference_request_key: Option<Key>,
    pub mixed_stage_key: Option<Key>,
    pub producer: Option<&'static str>,
    pub metal_entry: Option<String>,
    pub msl_hash: Option<Key>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_notes: Vec<dxil_metal::native::SourceNote>,
    pub artifact_key: Option<Key>,
    pub metallib_hash: Option<Key>,
    pub blocker: Option<Blocker>,
}

impl Stage {
    pub fn new(stage: &'static str, shader_hash: Key) -> Self {
        Self {
            stage,
            expected_stage: None,
            export_name: None,
            shader_hash,
            optimize: None,
            native_stage_key: None,
            profile: None,
            source_entry: None,
            request_key: None,
            reference_request_key: None,
            mixed_stage_key: None,
            producer: None,
            metal_entry: None,
            msl_hash: None,
            source_notes: Vec::new(),
            artifact_key: None,
            metallib_hash: None,
            blocker: None,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Recipe {
    pub portable_recipe_key: Key,
    pub wire: Wire,
    pub kind: &'static str,
    pub policy_key: Option<Key>,
    pub renderer_recipe_key: Option<Key>,
    pub mixed_group_key: Option<Key>,
    pub group_key: Option<Key>,
    pub group_recipes: usize,
    pub required_icb_states: Vec<bool>,
    pub device_keys: Vec<Key>,
    pub root_hash: Option<Key>,
    pub blob_hashes: Vec<Key>,
    pub inputs_verified: bool,
    pub stages: Vec<Stage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ray_state: Option<crate::ray::RayState>,
    pub translation: Check,
    pub metallib: Check,
    pub linked_pso: Check,
    pub dispatch: Check,
    pub blocker: Option<Blocker>,
}

impl Recipe {
    pub fn new(portable_recipe_key: Key, wire: Wire) -> Self {
        // Independently versioned graphs retain their known outer kind
        // even when the current reader cannot decode the nested payload.
        let kind = match (wire.version, wire.kind) {
            (Some(RECORD_VERSION), Some(KIND_RAYTRACING)) => "raytracing",
            (Some(RECORD_VERSION), Some(KIND_SM13)) => "sm13",
            (Some(RECORD_VERSION), Some(KIND_OPENGL)) => "opengl",
            _ => "unknown",
        };
        Self {
            portable_recipe_key,
            wire,
            kind,
            policy_key: None,
            renderer_recipe_key: None,
            mixed_group_key: None,
            group_key: None,
            group_recipes: 0,
            required_icb_states: vec![],
            device_keys: vec![],
            root_hash: None,
            blob_hashes: vec![],
            inputs_verified: false,
            stages: vec![],
            ray_state: None,
            translation: Check::NotRun,
            metallib: Check::NotRun,
            linked_pso: Check::NotRun,
            dispatch: Check::NotRun,
            blocker: None,
        }
    }

    pub fn stage_group_key(&self) -> Option<Key> {
        let mut group = KeyHasher::new("native-coverage/stage-requests/v1");
        for s in &self.stages {
            group.bytes(s.stage.as_bytes()).u128(s.request_key?.0);
        }
        Some(Key(group.finish()))
    }

    fn passed(&self, phase: Phase) -> bool {
        self.blocker.is_none()
            && match phase {
                Phase::Translate => self.translation == Check::Passed,
                Phase::Metallib => self.metallib == Check::Passed,
                Phase::Link => self.linked_pso == Check::Passed,
                Phase::Input | Phase::Preflight => false,
            }
    }

    pub fn first_failure(&self) -> Option<Blocker> {
        self.stages
            .iter()
            .filter_map(|s| s.blocker.as_ref())
            // An invalid partner must survive another stage's capability decline.
            .min_by_key(|b| (b.phase, b.category == Category::Unsupported))
            .cloned()
    }
}

#[derive(Default, Serialize)]
pub struct Counts {
    pub recipes: usize,
    pub translated: usize,
    pub metallibs: usize,
    pub linked_psos: usize,
    pub dispatched: usize,
    pub unsupported: usize,
    pub invalid: usize,
    pub errors: usize,
    /// Includes observations from translated stages of otherwise rejected
    /// recipes. A recipe may appear under several kinds, but only once per kind.
    pub recipes_with_notes: usize,
    pub translated_with_notes: usize,
    pub source_notes_by_kind: BTreeMap<&'static str, usize>,
}

impl Counts {
    fn add(&mut self, r: &Recipe) {
        self.recipes += 1;
        self.translated += usize::from(r.translation == Check::Passed);
        self.metallibs += usize::from(r.metallib == Check::Passed);
        self.linked_psos += usize::from(r.linked_pso == Check::Passed);
        self.dispatched += usize::from(r.dispatch == Check::Passed);
        let kinds: BTreeSet<_> = r
            .stages
            .iter()
            .flat_map(|s| s.source_notes.iter().map(|note| note.kind()))
            .collect();
        if !kinds.is_empty() {
            self.recipes_with_notes += 1;
            self.translated_with_notes += usize::from(r.translation == Check::Passed);
        }
        for kind in kinds {
            *self.source_notes_by_kind.entry(kind).or_default() += 1;
        }
        match r.blocker.as_ref().map(|b| b.category) {
            Some(Category::Unsupported) => self.unsupported += 1,
            Some(Category::Invalid) => self.invalid += 1,
            Some(Category::Error) => self.errors += 1,
            None => (),
        }
    }
}

#[derive(Default)]
struct Affected {
    recipes: usize,
    requests: BTreeSet<Key>,
    shaders: BTreeSet<Key>,
    example: Option<Key>,
}

#[derive(Serialize)]
pub struct Reason {
    pub category: Category,
    pub phase: Phase,
    pub stage: Option<&'static str>,
    pub reason: String,
    pub recipes: usize,
    pub distinct_requests: usize,
    pub distinct_shaders: usize,
    pub example_recipe: Key,
}

#[derive(Default, Serialize)]
pub struct Summary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub msl_reuse: Option<dxil_metal::cache::MslReuseStats>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub standalone_reuse: Option<dxil_metal::cache::StandaloneReuseStats>,
    pub frames: usize,
    pub verified_blobs: usize,
    pub compile_attempts: u64,
    pub compile_failures: u64,
    pub distinct_policy_keys: usize,
    pub distinct_groups: usize,
    pub distinct_requests: usize,
    pub totals: Counts,
    pub by_kind: BTreeMap<&'static str, Counts>,
    pub distinct_shaders_by_profile: BTreeMap<String, usize>,
    pub first_blockers: Vec<Reason>,
}

#[derive(Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub requested: Phase,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub build_recipes: BTreeSet<Key>,
    pub target: String,
    pub gpu_family: String,
    pub native_compiler: Option<String>,
    pub mixed_compiler: Option<String>,
    pub device: Option<String>,
    pub records_hash: Key,
    pub manifest_digest: Key,
    pub inventory_complete: bool,
    pub coverage_complete: bool,
    pub frame_error: Option<String>,
    pub blob_errors: BTreeMap<Key, String>,
    pub setup_errors: Vec<String>,
    pub summary: Summary,
    pub recipes: Vec<Recipe>,
    pub device_variants: Vec<crate::validate::DeviceVariant>,
}

impl Report {
    pub fn new(input: &Input, requested: Phase, build_recipes: BTreeSet<Key>) -> Self {
        let blob_errors: BTreeMap<_, _> = input
            .blobs
            .iter()
            .filter_map(|(&key, result)| result.as_ref().err().map(|e| (key, e.clone())))
            .collect();
        let verified_blobs = input.blobs.len() - blob_errors.len();
        // A DXIL-only translation can run without consulting the toolchain.
        // Still check the claimed target with the compiler's own parser.
        let mut setup_errors = vec![];
        if let Err(e) = dxil_metal::native::native_target() {
            setup_errors.push(format!("invalid PORT_SHADER_TARGET ({e})"));
        }
        Self {
            schema_version: 1,
            requested,
            build_recipes,
            target: std::env::var_os("PORT_SHADER_TARGET")
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("macos-{}", dxil_metal::compiler::DEFAULT_MIN_MACOS)),
            gpu_family: format!("{:?}", dxil_metal::CompileOptions::default().min_gpu_family),
            native_compiler: None,
            mixed_compiler: None,
            device: None,
            records_hash: input.records_hash,
            manifest_digest: Key(compute_keys_digest(input.frames.keys().map(|k| k.0))),
            inventory_complete: input.frame_error.is_none() && blob_errors.is_empty(),
            coverage_complete: false,
            frame_error: input.frame_error.clone(),
            blob_errors,
            setup_errors,
            summary: Summary {
                verified_blobs,
                ..Default::default()
            },
            recipes: vec![],
            device_variants: vec![],
        }
    }

    pub fn summarize(&mut self) {
        let mut groups = BTreeMap::new();
        let mut policies = BTreeSet::new();
        let mut requests = BTreeSet::new();
        let mut profiles: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        let mut blockers = BTreeMap::new();
        let s = &mut self.summary;
        for r in &self.recipes {
            self.inventory_complete &= r.inputs_verified;
            s.frames += r.wire.occurrences;
            s.totals.add(r);
            s.by_kind.entry(r.kind).or_default().add(r);
            if let Some(k) = r.group_key {
                *groups.entry(k).or_insert(0) += 1;
            }
            policies.extend(r.policy_key);
            // A whole-state ray library is one request, even when it exports
            // many aliases or includes a fused hit group.
            let linked_request = r.ray_state.as_ref().map(|_| r.portable_recipe_key);
            requests.extend(linked_request);
            for stage in &r.stages {
                requests.extend(stage.request_key);
                if let Some(p) = &stage.profile {
                    profiles
                        .entry(p.clone())
                        .or_default()
                        .insert(stage.shader_hash);
                }
            }
            if let Some(b) = &r.blocker {
                let a = blockers
                    .entry((b.category, b.phase, b.stage, b.reason.clone()))
                    .or_insert_with(Affected::default);
                a.example.get_or_insert(r.portable_recipe_key);
                a.recipes += 1;
                a.requests.extend(linked_request);
                for stage in &r.stages {
                    if b.stage.is_none_or(|name| name == stage.stage) {
                        a.requests.extend(stage.request_key);
                        a.shaders.insert(stage.shader_hash);
                    }
                }
            }
        }
        for r in &mut self.recipes {
            r.group_recipes = r.group_key.map_or(0, |k| groups[&k]);
        }
        s.distinct_policy_keys = policies.len();
        s.distinct_groups = groups.len();
        s.distinct_requests = requests.len();
        s.distinct_shaders_by_profile = profiles
            .into_iter()
            .map(|(p, set)| (p, set.len()))
            .collect();
        s.first_blockers = blockers
            .into_iter()
            .map(|((category, phase, stage, reason), a)| Reason {
                category,
                phase,
                stage,
                reason,
                recipes: a.recipes,
                distinct_requests: a.requests.len(),
                distinct_shaders: a.shaders.len(),
                example_recipe: a.example.unwrap(),
            })
            .collect();
        s.first_blockers
            .sort_by_key(|b| std::cmp::Reverse(b.recipes));
        self.coverage_complete = self.inventory_complete
            && self.setup_errors.is_empty()
            && !self.recipes.is_empty()
            && self.recipes.iter().all(|r| r.passed(self.requested));
    }

    fn first_error(&self) -> Option<(Key, &Blocker)> {
        // Also catch invalid inputs or tool errors hidden behind a different
        // stage's first unsupported diagnostic.
        self.recipes.iter().find_map(|r| {
            r.blocker
                .iter()
                .chain(r.stages.iter().filter_map(|s| s.blocker.as_ref()))
                .find(|b| b.category != Category::Unsupported)
                .map(|b| (r.portable_recipe_key, b))
        })
    }

    pub fn exit_code(&self, require_all: bool) -> u8 {
        if !self.inventory_complete
            || !self.setup_errors.is_empty()
            || self.first_error().is_some()
            || self.recipes.iter().any(|r| {
                self.build_recipes.contains(&r.portable_recipe_key) && !r.passed(self.requested)
            })
            || (require_all && !self.coverage_complete)
        {
            4
        } else {
            0
        }
    }

    pub fn print(&self) {
        let s = &self.summary;
        eprintln!(
            "Manifest {}   {} verified frames   {} verified blobs   {} requests",
            self.manifest_digest, s.frames, s.verified_blobs, s.distinct_requests
        );
        eprintln!(
            "{} distinct policy keys   {} request groups   target {}",
            s.distinct_policy_keys, s.distinct_groups, self.target
        );
        if let Some(import) = s.standalone_reuse {
            eprintln!(
                "{} indexed standalone libraries   {} verified imports   {} failures",
                import.indexed, import.imports, import.failures
            );
        }
        if !s.distinct_shaders_by_profile.is_empty() {
            let profiles: Vec<_> = s
                .distinct_shaders_by_profile
                .iter()
                .map(|(profile, count)| format!("{profile}={count}"))
                .collect();
            eprintln!("Distinct shaders   {}", profiles.join("  "));
        }
        eprintln!(
            "Requested {:?}   inventory complete={}   requested coverage complete={}",
            self.requested, self.inventory_complete, self.coverage_complete
        );
        if let Some(fp) = &self.native_compiler {
            eprintln!("Strict compiler {fp}");
            eprintln!(
                "{} library builds attempted, {} failed",
                s.compile_attempts, s.compile_failures
            );
        }
        if !self.build_recipes.is_empty() {
            eprintln!("Library and device checks limited to {} named records. Counts include the entire manifest.", self.build_recipes.len());
        }
        if let Some(fp) = &self.mixed_compiler {
            eprintln!("Unfiltered mixed identity {fp}");
        }
        if let Some(d) = &self.device {
            eprintln!("Device {d}");
        }
        if s.totals.recipes_with_notes != 0 {
            eprintln!(
                "Source notes affect {} recipes, including {} complete translations. See stages[].source_notes in --json.",
                s.totals.recipes_with_notes, s.totals.translated_with_notes
            );
            for (kind, n) in &s.totals.source_notes_by_kind {
                eprintln!("  {kind}   {n} recipes");
            }
        }
        eprintln!(
            "{:<16} {:>7} {:>7} {:>7} {:>7} {:>7} {:>11} {:>7} {:>7}",
            "Kind", "Recipes", "MSL", "Library", "PSO", "Run", "Unsupported", "Invalid", "Error"
        );
        for (kind, c) in s
            .by_kind
            .iter()
            .map(|(k, v)| (*k, v))
            .chain([("Total", &s.totals)])
        {
            eprintln!(
                "{kind:<16} {:>7} {:>7} {:>7} {:>7} {:>7} {:>11} {:>7} {:>7}",
                c.recipes,
                c.translated,
                c.metallibs,
                c.linked_psos,
                c.dispatched,
                c.unsupported,
                c.invalid,
                c.errors
            );
        }
        eprintln!("Counts require every recorded stage. No captured work was dispatched.");
        for e in self
            .frame_error
            .iter()
            .chain(self.blob_errors.values())
            .chain(&self.setup_errors)
        {
            eprintln!("  {e}");
        }
        if let Some((key, b)) = self.first_error() {
            eprintln!(
                "First invalid input or error   {key}   {:?}   {}",
                b.phase, b.detail
            );
        }
        for b in s.first_blockers.iter().take(15) {
            eprintln!(
                "{:>6} recipes  {:>5} requests  {:>5} shaders  {:?} {:?} {}  {}  (e.g. {})",
                b.recipes,
                b.distinct_requests,
                b.distinct_shaders,
                b.category,
                b.phase,
                b.stage.unwrap_or("-"),
                b.reason,
                b.example_recipe
            );
        }
    }
}
