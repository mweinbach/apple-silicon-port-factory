//! Closed inventory and lookup. This path is deliberately usable with an
//! empty tool search path, no build SDK and no writable cache.

use super::*;
use crate::{
    spirv_metal::MetalTarget,
    vulkan_shader::{DirectInfo, DirectStage, MSL_COMPILED},
    ShaderStage,
};
use serde::Deserialize;
use std::io::BufRead;

pub(super) const SCHEMA: &str = "port-vulkan-store-v1";
const LINK: &str = "PORT_VK_STORE linked inventory=";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub info: DirectInfo,
    pub msl_sha256: String,
    pub metallib_sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub request: Recipe,
    /// Same order as request.stages. Never resolve stages independently.
    pub stages: Vec<Artifact>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    pub schema: String,
    pub compiler: String,
    pub target: String,
    pub toolchain: String,
    /// Historical capture evidence. A compiled link needs a separate receipt
    /// from the actual target driver for this exact inventory.
    pub source_batches: BTreeSet<Vec<String>>,
    pub groups: BTreeMap<String, Group>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Index {
    pub sha256: String,
    pub inventory: Inventory,
}

#[derive(Debug)]
pub struct Store {
    root: PathBuf,
    target: MetalTarget,
    index: Index,
}

pub(super) fn target_name(target: MetalTarget) -> String {
    format!(
        "{}-{}.{}",
        target.platform.as_str(),
        target.min_os.0,
        target.min_os.1
    )
}

fn check_info(recipe: &Recipe, stage: u32, info: &DirectInfo) -> io::Result<ShaderStage> {
    let kind = match stage {
        1 => ShaderStage::Vertex,
        16 => ShaderStage::Fragment,
        32 => ShaderStage::Compute,
        _ => return Err(invalid("unknown Vulkan stage")),
    };
    if info.metal_entry.is_empty()
        || info.metal_entry.contains('\0')
        || (stage == 32) != info.workgroup.is_some()
        || info.workgroup.is_some_and(|dims| dims.contains(&0))
        || info
            .sizes_buffer
            .is_some_and(|b| b >= 31 || recipe.driver.metadata_version == 0)
    {
        return Err(invalid(
            "invalid direct stage name, workgroup or implicit buffer",
        ));
    }
    let mut used = BTreeSet::new();
    for &(set, binding) in &info.used_bindings {
        if !used.insert((set, binding))
            || !recipe.sets.get(set as usize).is_some_and(|bindings| {
                bindings
                    .iter()
                    .any(|b| b.binding == binding && b.stages & stage != 0 && b.count > 0)
            })
        {
            return Err(invalid(
                "direct binding absent from the requested stage layout or repeated",
            ));
        }
    }
    let mut attributes = BTreeSet::new();
    for &location in &info.used_attributes {
        if stage != 1
            || !attributes.insert(location)
            || !recipe
                .graphics
                .as_ref()
                .is_some_and(|g| g.attributes.iter().any(|a| a.location == location))
        {
            return Err(invalid(
                "direct attribute absent from vertex input or repeated",
            ));
        }
    }
    Ok(kind)
}

fn library(
    root: &Path,
    target: MetalTarget,
    recipe: &Recipe,
    stage: u32,
    artifact: &Artifact,
) -> io::Result<Vec<u8>> {
    let kind = check_info(recipe, stage, &artifact.info)?;
    check_digest(&artifact.msl_sha256)?;
    let data = read_blob(root, &artifact.metallib_sha256, "metallib")?;
    target.check_deployment(&data).map_err(invalid)?;
    if data[10] != 0 {
        return Err(invalid("expected executable Metal IR library"));
    }
    crate::formats::check_single_export(&data, kind, &artifact.info.metal_entry)
        .map_err(invalid)?;
    Ok(data)
}

fn compiled(data: &[u8], info: &DirectInfo) -> io::Result<DirectStage> {
    let mut words = Vec::with_capacity(1 + data.len().div_ceil(4));
    words.push(MSL_COMPILED);
    for chunk in data.chunks(4) {
        let mut word = [0; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        words.push(u32::from_le_bytes(word));
    }
    let stage = DirectStage {
        words,
        info: info.clone(),
    };
    if stage.code_size().map_err(invalid)? != data.len() + 4 {
        return Err(invalid("wrong direct library length"));
    }
    Ok(stage)
}

impl Store {
    /// Verify a complete build, including foreign Apple targets. Installation
    /// and playback must also check the intended deployment and driver ABI.
    pub fn open(root: &Path) -> io::Result<Self> {
        let files = names(root)?;
        let index: Index = parse(&read(root, INDEX)?)?;
        let inv = &index.inventory;
        if inv.schema != SCHEMA || index.sha256 != digest(&json(inv)?) {
            return Err(invalid("wrong Vulkan inventory version or checksum"));
        }
        if inv.compiler != env!("PORT_SHADER_BUILD") {
            return Err(invalid(
                "Vulkan inventory and shader compiler build differ. Rebuild from the capture",
            ));
        }
        let target = crate::native::parse_target(&inv.target).map_err(invalid)?;
        let flags = inv
            .toolchain
            .rsplit_once(" flags=")
            .map_or("", |(_, flags)| flags);
        if inv.target != target_name(target)
            || !target.matches_offline_identity(&inv.toolchain)
            || !flags.split_whitespace().any(|f| f == "-fno-fast-math")
            || !flags.split_whitespace().any(|f| f == "-ffp-contract=off")
            || flags.contains("-fmetal-rtz-fp-conversion")
        {
            return Err(invalid("wrong Vulkan offline deployment or Metal profile"));
        }
        let linked = linked_keys(&inv.groups, &inv.source_batches)?;
        if inv.groups.is_empty() || linked.len() != inv.groups.len() {
            return Err(invalid("empty or incompletely linked Vulkan inventory"));
        }
        let mut expected = BTreeSet::from([INDEX.to_owned()]);
        for (key, group) in &inv.groups {
            check_recipe(key, &group.request)?;
            if group.stages.len() != group.request.stages.len() {
                return Err(invalid(format!("{key}: incomplete Vulkan group")));
            }
            for (stage, artifact) in group.request.stages.iter().zip(&group.stages) {
                library(root, target, &group.request, stage.stage, artifact)
                    .map_err(|e| invalid(format!("{key}: {e}")))?;
                expected.insert(format!("{}.metallib", artifact.metallib_sha256));
            }
        }
        if files != expected {
            return Err(invalid(format!(
                "unexpected or missing Vulkan files: {:?}",
                files.symmetric_difference(&expected).next()
            )));
        }
        Ok(Self {
            root: root.canonicalize()?,
            target,
            index,
        })
    }

    pub fn id(&self) -> &str {
        &self.index.sha256
    }

    pub fn inventory(&self) -> &Inventory {
        &self.index.inventory
    }

    pub fn target(&self) -> MetalTarget {
        self.target
    }

    pub fn require_target(&self, expected: MetalTarget) -> io::Result<()> {
        if expected != self.target {
            return Err(invalid(format!(
                "expected Vulkan target {expected:?}, found {:?}",
                self.target
            )));
        }
        Ok(())
    }

    /// Check the *entire* requested capture, including the exact batch records.
    /// Subsets, extra recipes and missing links all fail.
    pub fn verify_capture(&self, capture: &Capture) -> io::Result<()> {
        let inv = self.inventory();
        if inv.source_batches != capture.batches
            || inv.groups.len() != capture.requests.len()
            || capture
                .requests
                .iter()
                .any(|(key, recipe)| inv.groups.get(key).map(|g| &g.request) != Some(recipe))
        {
            return Err(invalid(
                "Vulkan inventory differs from the requested capture",
            ));
        }
        Ok(())
    }

    /// All stages or an error. Recheck actual bytes on every read so a replaced
    /// library cannot use an earlier verification. No alternate roots or modes.
    pub fn load(&self, request: &ProgramRequest) -> io::Result<Vec<DirectStage>> {
        let requested = recipe(request)?;
        let key = digest(&json(&requested)?);
        let group = self
            .inventory()
            .groups
            .get(&key)
            .filter(|g| g.request == requested)
            .ok_or_else(|| invalid(format!("missing Vulkan group {key} in {}", self.id())))?;
        requested
            .stages
            .iter()
            .zip(&group.stages)
            .map(|(stage, artifact)| {
                let data = library(&self.root, self.target, &requested, stage.stage, artifact)?;
                compiled(&data, &artifact.info)
            })
            .collect()
    }

    /// Emit only after MoltenVK successfully linked the complete batch from
    /// these compiled modules. The inventory ID binds all stage bytes and ABI.
    pub fn link_report(&self, requests: &[&ProgramRequest]) -> io::Result<String> {
        let keys = batch_keys(requests)?;
        if keys
            .iter()
            .any(|k| !self.inventory().groups.contains_key(k))
        {
            return Err(invalid("linked Vulkan request outside the inventory"));
        }
        Ok(format!("{LINK}{} groups={}", self.id(), keys.join(",")))
    }

    /// Check a fresh runner log. This is evidence of device pipeline creation,
    /// distinct from offline compilation, dispatch, drawing or correct output.
    pub fn verify_links(&self, log: impl BufRead) -> io::Result<()> {
        let mut missing: BTreeSet<_> = self.inventory().groups.keys().cloned().collect();
        for line in log.lines() {
            let line = line?;
            let Some((_, report)) = line.split_once(LINK) else {
                continue;
            };
            let (id, keys) = report
                .trim_end()
                .split_once(" groups=")
                .ok_or_else(|| invalid("malformed Vulkan link report"))?;
            if id != self.id() {
                return Err(invalid("Vulkan link report from a different inventory"));
            }
            for key in keys.split(',') {
                if !self.inventory().groups.contains_key(key) {
                    return Err(invalid(format!("unexpected linked Vulkan group {key}")));
                }
                missing.remove(key);
            }
        }
        if !missing.is_empty() {
            return Err(invalid(format!(
                "missing compiled Vulkan links {missing:?}"
            )));
        }
        Ok(())
    }
}
