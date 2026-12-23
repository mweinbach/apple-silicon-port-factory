//! Proactive graphics, shader, PSO-manifest, CUDA/DLSS cubin, frame-capture, and
//! boot-report hazard scanner suite (`graphics-audit`, `shader-audit`, `pso-audit`,
//! `cubin-audit`, `frame-audit`).
//!
//! 100% game-agnostic: inspects arbitrary user-supplied shader blobs, manifests,
//! PE/DLL binaries, PNG captures, and `port-runner --report-json` files for
//! D3D12-vs-Apple-Silicon / Metal 4 divergences and compiler/pipeline gaps.

pub mod cubin;
pub mod frames;
pub mod pso;
pub mod report;
pub mod shaders;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::json_output::{JsonObj, JsonValue};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error = 0,
    Warn = 1,
    Info = 2,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warn => "WARN ",
            Self::Info => "INFO ",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "error" | "err" => Some(Self::Error),
            "warn" | "warning" => Some(Self::Warn),
            "info" => Some(Self::Info),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub id: String,
    pub severity: Severity,
    pub category: &'static str,
    pub title: String,
    pub count: u64,
    pub mitigated: bool,
    pub detail: String,
    pub samples: Vec<String>,
    pub hint: Option<String>,
}

impl Finding {
    pub fn to_json(&self) -> JsonValue {
        JsonObj::new()
            .str("id", &self.id)
            .str("severity", self.severity.as_str())
            .str("category", self.category)
            .str("title", &self.title)
            .u64("count", self.count)
            .bool("mitigated", self.mitigated)
            .str("detail", &self.detail)
            .str_array("samples", self.samples.iter().map(String::as_str))
            .opt_str("hint", self.hint.clone())
            .build()
    }
}

#[derive(Debug, Clone, Default)]
pub struct AuditReport {
    pub sections: Vec<SectionSummary>,
    pub findings: Vec<Finding>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SectionSummary {
    pub name: &'static str,
    pub headline: String,
    pub metrics: BTreeMap<String, JsonValue>,
}

impl AuditReport {
    pub fn merge(&mut self, other: AuditReport) {
        self.sections.extend(other.sections);
        self.findings.extend(other.findings);
        self.notes.extend(other.notes);
    }

    pub fn counts_by_severity(&self) -> (usize, usize, usize) {
        let (mut e, mut w, mut i) = (0, 0, 0);
        for f in &self.findings {
            match f.severity {
                Severity::Error => e += 1,
                Severity::Warn => w += 1,
                Severity::Info => i += 1,
            }
        }
        (e, w, i)
    }

    pub fn fails_threshold(&self, threshold: Option<Severity>) -> bool {
        let Some(th) = threshold else {
            return false;
        };
        self.findings.iter().any(|f| f.severity <= th)
    }

    pub fn sort_findings(&mut self) {
        self.findings.sort_by(|a, b| {
            a.severity
                .cmp(&b.severity)
                .then_with(|| a.mitigated.cmp(&b.mitigated))
                .then_with(|| b.count.cmp(&a.count))
                .then_with(|| a.id.cmp(&b.id))
        });
    }

    pub fn suggestions(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for f in &self.findings {
            if let Some(ref h) = f.hint {
                if seen.insert(h.clone()) {
                    out.push(h.clone());
                }
            }
        }
        out
    }

    pub fn format_human(&mut self) -> String {
        self.sort_findings();
        let mut out = String::new();
        for sec in &self.sections {
            let _ = writeln!(out, "[{}] {}", sec.name, sec.headline);
        }
        for note in &self.notes {
            let _ = writeln!(out, "  note: {note}");
        }
        let (errs, warns, infos) = self.counts_by_severity();
        let _ = writeln!(
            out,
            "\nSummary: {errs} error finding(s), {warns} warning finding(s), {infos} info finding(s)"
        );
        if self.findings.is_empty() {
            let _ = writeln!(out, "  (clean — no findings reported)");
            return out;
        }
        for f in &self.findings {
            let mit = if f.mitigated { " [mitigated]" } else { "" };
            let _ = writeln!(
                out,
                "  [{}] {} ({}) x{}{mit}: {} — {}",
                f.severity.tag(),
                f.id,
                f.category,
                f.count,
                f.title,
                f.detail
            );
            for s in &f.samples {
                let _ = writeln!(out, "          - {s}");
            }
        }
        let hints = self.suggestions();
        if !hints.is_empty() {
            let _ = writeln!(out, "\nSuggested checks / knobs:");
            for h in hints {
                let _ = writeln!(out, "  * {h}");
            }
        }
        out
    }

    pub fn to_json(&mut self) -> JsonValue {
        self.sort_findings();
        let (errs, warns, infos) = self.counts_by_severity();
        let sections: Vec<JsonValue> = self
            .sections
            .iter()
            .map(|s| {
                let metrics = JsonValue::Object(
                    s.metrics.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                );
                JsonObj::new()
                    .str("name", s.name)
                    .str("headline", &s.headline)
                    .val("metrics", metrics)
                    .build()
            })
            .collect();
        let findings: Vec<JsonValue> = self.findings.iter().map(Finding::to_json).collect();
        JsonObj::new()
            .val(
                "summary",
                JsonObj::new()
                    .usize("errors", errs)
                    .usize("warnings", warns)
                    .usize("info", infos)
                    .build(),
            )
            .val("sections", JsonValue::Array(sections))
            .val("findings", JsonValue::Array(findings))
            .str_array("notes", self.notes.iter().map(String::as_str))
            .str_array("suggestions", self.suggestions())
            .build()
    }
}

#[derive(Default)]
pub(crate) struct Bucket {
    pub count: u64,
    pub samples: Vec<String>,
}

impl Bucket {
    pub fn record(&mut self, max_samples: usize, sample: impl FnOnce() -> String) {
        self.count += 1;
        if self.samples.len() < max_samples {
            let s = sample();
            if !self.samples.contains(&s) {
                self.samples.push(s);
            }
        }
    }

    pub fn merge(&mut self, other: Bucket, max_samples: usize) {
        self.count += other.count;
        for s in other.samples {
            if self.samples.len() >= max_samples {
                break;
            }
            if !self.samples.contains(&s) {
                self.samples.push(s);
            }
        }
    }
}

/// Normalize long hex literals, `block N instruction M` coordinates, and
/// trailing whitespace so related compiler/translator failure messages
/// aggregate cleanly.
pub(crate) fn normalize_error(raw: &str) -> String {
    let line = raw.lines().next().unwrap_or(raw).trim();
    let mut out = String::with_capacity(line.len().min(200));
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() && out.len() < 180 {
        if let Some(rest) = line[i..].strip_prefix("block ") {
            let d1 = rest.bytes().take_while(u8::is_ascii_digit).count();
            if d1 > 0 {
                if let Some(rest2) = rest[d1..].strip_prefix(" instruction ") {
                    let d2 = rest2.bytes().take_while(u8::is_ascii_digit).count();
                    if d2 > 0 {
                        out.push_str("block <n> instruction <n>");
                        i += "block ".len() + d1 + " instruction ".len() + d2;
                        continue;
                    }
                }
            }
        }
        if i + 2 < b.len()
            && b[i] == b'0'
            && (b[i + 1] == b'x' || b[i + 1] == b'X')
            && b[i + 2].is_ascii_hexdigit()
        {
            let mut j = i + 2;
            while j < b.len() && b[j].is_ascii_hexdigit() {
                j += 1;
            }
            if j - (i + 2) >= 6 {
                out.push_str("0x<hex>");
            } else {
                out.push_str(&line[i..j]);
            }
            i = j;
            continue;
        }
        if b[i].is_ascii_hexdigit() && (i == 0 || !b[i - 1].is_ascii_alphanumeric()) {
            let mut j = i;
            while j < b.len() && b[j].is_ascii_hexdigit() {
                j += 1;
            }
            if j - i >= 16 && (j == b.len() || !b[j].is_ascii_alphanumeric()) {
                out.push_str("<hash>");
                i = j;
                continue;
            }
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    if i < b.len() {
        out.push_str("...");
    }
    out
}

/// Options for the unified [`audit_all`] auto-detecting entry point.
#[derive(Debug, Clone)]
pub struct UnifiedOptions {
    pub shaders: shaders::ShaderAuditOptions,
    pub pso: pso::PsoAuditOptions,
    pub cubin: cubin::CubinAuditOptions,
    pub frames: frames::FrameAuditOptions,
    pub reports: Vec<PathBuf>,
}

impl Default for UnifiedOptions {
    fn default() -> Self {
        Self {
            shaders: shaders::ShaderAuditOptions::default(),
            pso: pso::PsoAuditOptions::default(),
            cubin: cubin::CubinAuditOptions::default(),
            frames: frames::FrameAuditOptions::default(),
            reports: Vec::new(),
        }
    }
}

/// Auto-classify user-supplied paths (game directories, shader manifests, PSO
/// manifests, shader blobs, PE/DLLs, PNG frames, and boot reports) and run every
/// applicable scanner.
pub fn audit_all(targets: &[PathBuf], opts: &UnifiedOptions) -> anyhow::Result<AuditReport> {
    let mut shader_targets = Vec::new();
    let mut pso_targets = Vec::new();
    let mut cubin_targets = Vec::new();
    let mut frame_targets = Vec::new();
    let mut report_targets = opts.reports.clone();

    for t in targets {
        if t.is_file() {
            let ext = t
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            let fname = t
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if fname == "records.aw2m" {
                if let Some(p) = t.parent() {
                    shader_targets.push(p.to_path_buf());
                }
            } else if fname == "records.p2m" {
                if let Some(p) = t.parent() {
                    pso_targets.push(p.to_path_buf());
                }
            } else if matches!(ext.as_str(), "dxil" | "dxbc" | "cso" | "spv" | "aw2s" | "wgsl") {
                shader_targets.push(t.clone());
            } else if matches!(ext.as_str(), "dll" | "exe" | "cubin" | "fatbin") {
                cubin_targets.push(t.clone());
                if opts.shaders.embedded {
                    shader_targets.push(t.clone());
                }
            } else if ext == "png" {
                frame_targets.push(t.clone());
            } else if ext == "json" {
                report_targets.push(t.clone());
            } else {
                shader_targets.push(t.clone());
            }
        } else if t.is_dir() {
            classify_dir(
                t,
                &mut shader_targets,
                &mut pso_targets,
                &mut cubin_targets,
                &mut frame_targets,
            );
        } else {
            anyhow::bail!("path does not exist: {}", t.display());
        }
    }

    let mut combined = AuditReport::default();
    if !shader_targets.is_empty() {
        combined.merge(shaders::audit_shaders(&shader_targets, &opts.shaders)?);
    }
    if !pso_targets.is_empty() {
        combined.merge(pso::audit_pso_manifests(&pso_targets, &opts.pso)?);
    }
    if !cubin_targets.is_empty() {
        combined.merge(cubin::audit_cubins(&cubin_targets, &opts.cubin)?);
    }
    if !frame_targets.is_empty() {
        combined.merge(frames::audit_frames(&frame_targets, &opts.frames)?);
    }
    if !report_targets.is_empty() {
        combined.merge(report::audit_boot_reports(
            &report_targets,
            opts.shaders.max_samples,
        )?);
    }
    if combined.sections.is_empty() {
        combined.notes.push(
            "no recognizable shaders, manifests, DLLs/cubins, PNG frames, or report JSONs found in targets".into(),
        );
    }
    Ok(combined)
}

fn classify_dir(
    dir: &Path,
    shader_targets: &mut Vec<PathBuf>,
    pso_targets: &mut Vec<PathBuf>,
    cubin_targets: &mut Vec<PathBuf>,
    frame_targets: &mut Vec<PathBuf>,
) {
    if dir.join("records.aw2m").is_file() {
        shader_targets.push(dir.to_path_buf());
        return;
    }
    if dir.join("records.p2m").is_file() {
        pso_targets.push(dir.to_path_buf());
        return;
    }
    let mut has_shader = false;
    let mut has_pe = false;
    let mut has_png = false;
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    let mut visited = 0usize;
    while let Some((cur, depth)) = stack.pop() {
        if depth > 4 || visited > 2000 {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&cur) else {
            continue;
        };
        for entry in rd.flatten() {
            visited += 1;
            let p = entry.path();
            if p.is_dir() {
                if p.join("records.aw2m").is_file() {
                    shader_targets.push(p);
                } else if p.join("records.p2m").is_file() {
                    pso_targets.push(p);
                } else {
                    stack.push((p, depth + 1));
                }
            } else if p.is_file() {
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                match ext.as_str() {
                    "dxil" | "dxbc" | "cso" => has_shader = true,
                    "dll" | "exe" | "cubin" | "fatbin" => has_pe = true,
                    "png" => has_png = true,
                    _ => {}
                }
            }
        }
    }
    if has_shader {
        shader_targets.push(dir.to_path_buf());
    }
    if has_pe {
        cubin_targets.push(dir.to_path_buf());
    }
    if has_png {
        frame_targets.push(dir.to_path_buf());
    }
}

pub(crate) fn is_integer_dxgi_format(fmt: u32) -> bool {
    matches!(
        fmt,
        3 | 4
            | 12
            | 14
            | 17
            | 18
            | 25
            | 30
            | 32
            | 36
            | 38
            | 42
            | 43
            | 50
            | 52
            | 57
            | 59
            | 62
            | 64
    )
}

pub(crate) fn narrow_float_dxgi_name(fmt: u32) -> Option<&'static str> {
    match fmt {
        10 => Some("R16G16B16A16_FLOAT"),
        26 => Some("R11G11B10_FLOAT"),
        34 => Some("R16G16_FLOAT"),
        54 => Some("R16_FLOAT"),
        67 => Some("R9G9B9E5_SHAREDEXP"),
        _ => None,
    }
}
