//! Read-only capture discovery and structural diagnostics. Only the native
//! compiler and cache-only second pass can establish full shader coverage.
use anyhow::{ensure, Context, Result};
use dxil_metal::{
    manifest::{Manifest, ManifestKind},
    precompiled,
    pso_manifest::{export_portable_manifests, PortablePsoManifest, PsoRecipe},
    CompileOptions, StageInMode,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Default, Serialize, Debug)]
pub struct Sources {
    pub shaders: Vec<PathBuf>,
    pub pipelines: Vec<PathBuf>,
}

fn app_info(app: &Path) -> Result<crate::plist_xml::Dictionary> {
    crate::plist_xml::Value::from_file(app.join("Contents/Info.plist"))?
        .into_dictionary()
        .context("invalid app plist")
}

fn app_field(app: &Path, name: &str) -> Result<String> {
    let info = app_info(app)?;
    let s = info
        .get(name)
        .and_then(crate::plist_xml::Value::as_string)
        .context("missing bundle identity")?;
    ensure!(
        !s.is_empty() && s != "." && s != ".." && !s.contains('/'),
        "invalid {name}"
    );
    Ok(s.to_owned())
}

pub fn container(app: &Path, home: &Path) -> Result<PathBuf> {
    Ok(home
        .join("Library/Application Support/PortFactory/Containers")
        .join(app_field(app, "CFBundleIdentifier")?)
        .join("ShaderCache"))
}

pub fn executable(app: &Path) -> Result<PathBuf> {
    ensure!(
        !precompiled::macos_inventory_required(&app.join("Contents/Resources/ShaderCache"))?,
        "sealed apps disable recording. Use the original capture or a development app"
    );
    Ok(app
        .join("Contents/MacOS")
        .join(app_field(app, "CFBundleExecutable")?))
}

impl Sources {
    pub fn discover(src: &Path, home: &Path) -> Result<Self> {
        let mut sources = Self::default();
        if src.extension().is_some_and(|v| v == "app") {
            sources.scan(&container(src, home)?)?;
            sources.scan(&src.join("Contents/Resources/ShaderCache"))?;
        } else {
            sources.scan(src)?;
            sources.scan(&src.join("ShaderCache"))?;
        }
        ensure!(
            !sources.shaders.is_empty() || !sources.pipelines.is_empty(),
            "no capture records under {}. Run capture-shaders first",
            src.display()
        );
        Ok(sources)
    }
    fn scan(&mut self, root: &Path) -> Result<()> {
        for (file, dir, scoped, out) in [
            ("records.aw2m", "manifest", "manifests", &mut self.shaders),
            (
                "records.p2m",
                precompiled::RECIPES,
                "pso/pso_manifests",
                &mut self.pipelines,
            ),
        ] {
            let mut candidates = vec![root.to_path_buf(), root.join(dir)];
            if root.join(scoped).is_dir() {
                for entry in fs::read_dir(root.join(scoped))? {
                    candidates.push(entry?.path());
                }
            }
            candidates.sort();
            for p in candidates {
                if p.join(file).is_file() && !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        Ok(())
    }
    pub fn merge(&self, dir: &Path) -> Result<(Option<PathBuf>, Option<PathBuf>)> {
        self.inspect()?.require_supported()?;
        if self.shaders.len() <= 1 && self.pipelines.len() <= 1 {
            return Ok((
                self.shaders.first().cloned(),
                self.pipelines.first().cloned(),
            ));
        }
        let shader = dir.join("manifest");
        let pso = dir.join(precompiled::RECIPES);
        let (n, _) = Manifest::export_portable(&self.shaders, &shader)?;
        let mut count = 0;
        if !self.pipelines.is_empty() {
            let report =
                export_portable_manifests(&self.pipelines, &pso).map_err(anyhow::Error::msg)?;
            ensure!(
                report.recipes_skipped_missing_blobs == 0,
                "missing pipeline blobs"
            );
            count = report.recipes_written;
        }
        Ok(((n > 0).then_some(shader), (count > 0).then_some(pso)))
    }

    pub fn inspect(&self) -> Result<Summary> {
        let mut r = Summary::default();
        let mut blobs = HashSet::new();
        // Neutral records do not contain a deployment triple. A sealed
        // cache also carries an explicit target in its inventory header.
        for dir in self.shaders.iter().chain(&self.pipelines) {
            let Some(root) = dir
                .ancestors()
                .take(3)
                .find(|p| p.join(precompiled::INDEX).is_file())
            else {
                continue;
            };
            let index = fs::read_to_string(root.join(precompiled::INDEX))?;
            let fields: Vec<_> = index
                .lines()
                .next()
                .unwrap_or_default()
                .split('\t')
                .collect();
            if let Some(os) = fields.get(2) {
                r.os_targets
                    .insert(format!("{}-{os}", fields.get(9).unwrap_or(&"macos")));
            }
            if let Some(f) = fields
                .get(3)
                .and_then(|v| v.parse().ok())
                .and_then(dxil_metal::GpuFamily::apple_target)
            {
                r.gpu_families.insert(format!("{f:?}"));
            }
        }
        let sealed_target = !r.os_targets.is_empty();
        for dir in &self.shaders {
            let inv = Manifest::inventory(dir)?;
            for frame in inv.frames.iter().filter(|v| v.entry.is_err()) {
                r.corrupt_records += 1;
                r.issue("invalid shader record", frame.hash);
            }
            let m = inv.manifest;
            for e in &m.entries {
                let mut reasons = vec![];
                let kind = match e.kind {
                    ManifestKind::Sm13 { .. } => "Sm13",
                    ManifestKind::OpenGl { .. } => "OpenGl",
                    ManifestKind::Vulkan { .. } => "Vulkan",
                    ManifestKind::Direct3D => {
                        let o = &e.options;
                        r.gpu_families.insert(format!("{:?}", o.min_gpu_family));
                        if !sealed_target {
                            if let Some(os) = &o.min_macos {
                                r.os_targets.insert(format!("macos-{os}"));
                            }
                        }
                        if o.min_macos != CompileOptions::default().min_macos {
                            reasons.push("incompatible min_macos");
                        }
                        if o.stage_in_mode == StageInMode::SeparateFunction
                            && !o.geometry_tessellation_emulation
                        {
                            reasons.push("SeparateFunction");
                        }
                        if o.ray_tracing.is_some() {
                            reasons.push("ray_tracing");
                        }
                        if o.hit_group_type.is_some() {
                            reasons.push("hit_group_type");
                        }
                        if e.local_root_signature.is_some() {
                            reasons.push("local_root_signature");
                        }
                        "Direct3D"
                    }
                };
                *r.standalone_by_kind.entry(kind).or_default() += 1;
                r.standalone_requests += 1;
                for h in [e.root_signature, e.local_root_signature]
                    .into_iter()
                    .flatten()
                {
                    let p = dir.join(format!("rs/{h:032x}.rts0"));
                    if m.root_signature_blob(h).is_err() {
                        r.blob(&mut blobs, p, h);
                        reasons.push("invalid root signature");
                    }
                }
                if m.input(e).is_err() {
                    r.blob(&mut blobs, dir.join(e.input_path()), e.dxil_hash);
                    reasons.push("invalid input");
                }
                r.account(kind, e.key, &reasons);
            }
        }
        for dir in &self.pipelines {
            let m = PortablePsoManifest::load(dir).map_err(anyhow::Error::msg)?;
            if !m.clean_tail {
                r.corrupt_records += 1;
                r.issue("invalid PSO record tail", m.content_digest());
            }
            let stats = m.inspect(true);
            r.corrupt_blobs += stats.corrupt_blobs;
            r.missing_blobs += stats.missing_blobs;
            for e in &m.entries {
                let (kind, supported) = match e.recipe {
                    PsoRecipe::Compute { .. } => ("Compute", true),
                    PsoRecipe::Graphics { .. } => ("Graphics", true),
                    PsoRecipe::Mesh { .. } => ("Mesh", true),
                    PsoRecipe::OpenGl { .. } => ("OpenGl", true),
                    PsoRecipe::Vulkan { .. } => ("Vulkan", true),
                    PsoRecipe::Sm13 { .. } => ("Sm13", true),
                    PsoRecipe::Tessellation { .. } => ("Tessellation", true),
                    PsoRecipe::Geometry { .. } => ("Geometry", true),
                    PsoRecipe::Raytracing { .. } => ("Raytracing", true),
                };
                r.pso_recipes += 1;
                *r.recipes_by_variant.entry(kind).or_default() += 1;
                let mut reasons = vec![];
                if !supported {
                    reasons.push("linked pipeline unsupported");
                }
                if stats.missing_blobs + stats.corrupt_blobs > 0
                    && e.recipe
                        .blob_hashes()
                        .iter()
                        .any(|h| m.read_blob(*h).is_err())
                {
                    reasons.push("missing or corrupt blob");
                }
                #[cfg(target_os = "macos")]
                if reasons.is_empty() && precompiled::uses_dxbc_inputs(&e.recipe) {
                    if let Err(message) = d3d12_metal::metal::pso_manifest::visit_mobile_stages(
                        &m,
                        &e.recipe,
                        CompileOptions::default().min_gpu_family,
                        |_| Ok(()),
                    ) {
                        r.account(kind, e.key, &[&message]);
                        continue;
                    }
                }
                r.account(kind, e.key, &reasons);
            }
        }
        Ok(r)
    }
}

#[derive(Default, Serialize, Debug)]
pub struct Summary {
    standalone_requests: usize,
    standalone_by_kind: BTreeMap<&'static str, usize>,
    pso_recipes: usize,
    recipes_by_variant: BTreeMap<&'static str, usize>,
    ios_supported: usize,
    ios_unsupported: usize,
    missing_blobs: usize,
    corrupt_blobs: usize,
    corrupt_records: usize,
    gpu_families: BTreeSet<String>,
    os_targets: BTreeSet<String>,
    issues: BTreeMap<String, Issue>,
}
#[derive(Default, Serialize, Debug)]
struct Issue {
    count: usize,
    sample_hashes: Vec<String>,
}
impl Summary {
    fn issue(&mut self, reason: &str, key: u128) {
        let issue = self.issues.entry(reason.into()).or_default();
        issue.count += 1;
        if issue.sample_hashes.len() < 3 {
            issue.sample_hashes.push(format!("{key:032x}"));
        }
    }
    fn account(&mut self, kind: &str, key: u128, reasons: &[&str]) {
        if reasons.is_empty() {
            self.ios_supported += 1;
        } else {
            self.ios_unsupported += 1;
        }
        for reason in reasons {
            self.issue(&format!("{kind} / {reason}"), key);
        }
    }
    fn blob(&mut self, seen: &mut HashSet<PathBuf>, p: PathBuf, h: u128) {
        if !seen.insert(p.clone()) {
            return;
        }
        if p.exists() {
            self.corrupt_blobs += 1;
            self.issue("corrupt blob", h);
        } else {
            self.missing_blobs += 1;
            self.issue("missing blob", h);
        }
    }
    pub(crate) fn compatibility_issue(&self) -> Option<String> {
        if !self.issues.is_empty() {
            return Some(self.issues.keys().take(3).cloned().collect::<Vec<_>>().join(", "));
        }
        (self.ios_supported == 0).then(|| "empty shader capture".into())
    }

    pub(super) fn require_supported(&self) -> Result<()> {
        ensure!(
            self.issues.is_empty(),
            "incompatible iOS capture\n{}",
            serde_json::to_string_pretty(self)?
        );
        ensure!(
            self.ios_supported > 0,
            "empty shader capture. Record gameplay on Mac first"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dxil_metal::{manifest::ManifestWriter, ShaderStage};
    #[test]
    fn discover_and_merge_app_container_and_seed() -> Result<()> {
        let t = crate::bundle_common::TempDirGuard::create_unique("shader-discovery")?;
        let app = t.path().join("Fixture.app");
        let seed = app.join("Contents/Resources/ShaderCache");
        fs::create_dir_all(&seed)?;
        let mut info = crate::plist_xml::Dictionary::new();
        info.insert("CFBundleIdentifier".into(), "org.test.capture".into());
        crate::plist_xml::Value::Dictionary(info).to_file_xml(app.join("Contents/Info.plist"))?;
        let user = container(&app, t.path())?;
        assert!(Sources::discover(&app, t.path()).is_err());
        for (dir, opt) in [(&seed, false), (&user, true)] {
            ManifestWriter::open(dir.join("manifest"))?.record_opengl(
                "void main(){}",
                ShaderStage::Compute,
                opt,
            )?;
            assert_eq!(
                Sources::discover(dir, t.path())?
                    .inspect()?
                    .standalone_requests,
                1
            );
        }
        assert_eq!(
            Sources::discover(user.parent().unwrap(), t.path())?
                .shaders
                .len(),
            1
        );
        let input = Sources::discover(&app, t.path())?;
        assert_eq!(input.inspect()?.standalone_requests, 2);
        let (merged, pso) = input.merge(&t.path().join("merged"))?;
        assert_eq!(Manifest::load_strict(merged.unwrap())?.entries.len(), 2);
        assert!(pso.is_none());
        Ok(())
    }
}
