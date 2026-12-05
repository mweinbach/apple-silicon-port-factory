//! Offline Metal programs for hosts that implement the recorded interface.
//! These can contain several Metal functions per SPIR-V entry. Keep their
//! index distinct from direct MoltenVK captures. No guest bridge is implied.
//!
//! The ID identifies the complete inventory. Pin it externally or sign the
//! containing package to authenticate the bytes. Verification needs no SDK.

use super::{
    check_digest, digest, invalid, json, names, parse, playback::target_name, read, read_blob,
};
use crate::{
    spirv_metal::{normalize_spirv_le, MetalTarget, MetalToolchain},
    vulkan_shader::program::{self, Function, FunctionKind, Group, Stage},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

const INDEX: &str = "programs.json";
const SCHEMA: &str = "port-vulkan-programs/v1";

/// Input rules checked by the build host. A client of the Rust API must
/// validate against these rules in its load callback. Replay has no SPIR-V.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Validation {
    pub target_env: String,
    pub scalar_block_layout: bool,
}

impl Validation {
    pub fn check(&self) -> io::Result<()> {
        if !matches!(
            self.target_env.as_str(),
            "vulkan1.0" | "vulkan1.1" | "vulkan1.1spv1.4" | "vulkan1.2" | "vulkan1.3" | "vulkan1.4"
        ) {
            return Err(invalid("expected a Vulkan validation environment"));
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub request: Group,
    pub functions: Vec<Function>,
    pub interface: serde_json::Value,
    pub msl_sha256: String,
    pub metallib_sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    pub schema: String,
    pub compiler: String,
    pub target: String,
    pub toolchain: String,
    pub validation: Validation,
    pub programs: BTreeMap<String, Program>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    sha256: String,
    inventory: Inventory,
}

/// Holds the exact verified bytes. Later file replacement cannot change a link.
#[derive(Debug)]
pub struct Package {
    index: Index,
    target: MetalTarget,
    libraries: BTreeMap<String, Vec<u8>>,
}

fn check_library(target: MetalTarget, program: &Program, bytes: &[u8]) -> io::Result<()> {
    target.check_deployment(bytes).map_err(invalid)?;
    if bytes[10] != 0 || digest(bytes) != program.metallib_sha256 {
        return Err(invalid("wrong program library type or digest"));
    }
    program::check_names(&program.functions).map_err(invalid)?;
    program::check_interface(&program.interface).map_err(invalid)?;
    let expected = program
        .functions
        .iter()
        .map(|f| {
            let tag = match f.kind {
                FunctionKind::Vertex => 0,
                FunctionKind::Fragment => 1,
                FunctionKind::Kernel => 2,
                FunctionKind::Visible => 4,
                FunctionKind::Intersection => 6,
                FunctionKind::Mesh => 7,
                FunctionKind::Object => 8,
            };
            (f.name.clone(), tag)
        })
        .collect::<BTreeMap<_, _>>();
    if crate::formats::metal_exports(bytes).map_err(invalid)? != expected {
        return Err(invalid("Metal exports disagree with the program interface"));
    }
    Ok(())
}

fn words(raw: &[u8]) -> io::Result<Vec<u32>> {
    let bytes = normalize_spirv_le(raw).map_err(invalid)?;
    Ok(bytes
        .chunks_exact(4)
        .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
        .collect())
}

/// Identify the sole entry of a module for the single-file convenience path.
pub fn single(raw: &[u8]) -> io::Result<Group> {
    let mut entries = program::entries(&words(raw)?).map_err(invalid)?;
    if entries.len() != 1 {
        return Err(invalid(
            "supply an explicit program for a module without a unique entry",
        ));
    }
    let (model, entry) = entries.pop().unwrap();
    Ok(Group {
        label: "main".into(),
        stages: vec![program::Input {
            sha256: digest(raw),
            model: model.map(|m| m as u32),
            entry,
            specialization: Vec::new(),
        }],
    })
}

impl Package {
    /// The callback must supply Vulkan-validated bytes for each original digest.
    /// It runs once per distinct input. The second result contains the exact
    /// source by digest for inspection on the build host. It is never packaged.
    pub fn build(
        groups: &[Group],
        tools: &MetalToolchain,
        validation: Validation,
        mut load_validated: impl FnMut(&str) -> io::Result<Vec<u8>>,
    ) -> io::Result<(Self, BTreeMap<String, String>)> {
        validation.check()?;
        if crate::cache::source_compilation_disabled() {
            return Err(invalid(
                "building Vulkan programs requires source compilation",
            ));
        }
        let target = tools
            .target()
            .ok_or_else(|| invalid("explicit Metal destination required"))?;
        if target.msl != MetalTarget::macos(26, 0).msl {
            return Err(invalid("programs require the explicit Metal 4.0 profile"));
        }
        let mut inventory = Inventory {
            schema: SCHEMA.into(),
            compiler: env!("PORT_SHADER_BUILD").into(),
            target: target_name(target),
            toolchain: tools.identity().into(),
            validation,
            programs: BTreeMap::new(),
        };
        let mut modules = BTreeMap::new();
        let mut labels = BTreeSet::new();
        for group in groups {
            group.validate().map_err(invalid)?;
            if !labels.insert(&group.label) {
                return Err(invalid(format!("duplicate label {:?}", group.label)));
            }
            for s in &group.stages {
                if !modules.contains_key(&s.sha256) {
                    let bytes = load_validated(&s.sha256)?;
                    if digest(&bytes) != s.sha256 {
                        return Err(invalid(format!("wrong original bytes for {}", s.sha256)));
                    }
                    modules.insert(s.sha256.clone(), words(&bytes)?);
                }
            }
        }
        let mut sources = BTreeMap::new();
        let mut compiled = BTreeMap::new();
        let mut libraries = BTreeMap::new();
        for group in groups {
            let stages = group
                .stages
                .iter()
                .map(|s| {
                    Ok(Stage {
                        words: &modules[&s.sha256],
                        entry: &s.entry,
                        model: s.execution_model().map_err(invalid)?,
                        specialization: &s.specialization,
                    })
                })
                .collect::<io::Result<Vec<_>>>()?;
            let t = program::translate(&stages)
                .map_err(|e| invalid(format!("{}: {e}", group.label)))?;
            let src = digest(t.msl.as_bytes());
            if !compiled.contains_key(&src) {
                let bytes = tools
                    .compile(&t.msl)
                    .map_err(|e| invalid(format!("{}: {e}", group.label)))?;
                let lib = digest(&bytes);
                libraries.insert(lib.clone(), bytes);
                compiled.insert(src.clone(), lib);
                sources.insert(src.clone(), t.msl);
            }
            let item = Program {
                request: group.clone(),
                functions: t.functions,
                interface: t.interface,
                metallib_sha256: compiled[&src].clone(),
                msl_sha256: src,
            };
            inventory.programs.insert(group.label.clone(), item);
        }
        let index = Index {
            sha256: digest(&json(&inventory)?),
            inventory,
        };
        // Ensure the interface will survive a JSON round trip on another host.
        let index = parse(&json(&index)?)?;
        Ok((Self::checked(index, libraries)?, sources))
    }

    fn checked(index: Index, libraries: BTreeMap<String, Vec<u8>>) -> io::Result<Self> {
        let inv = &index.inventory;
        inv.validation.check()?;
        if inv.schema != SCHEMA || inv.programs.is_empty() || index.sha256 != digest(&json(inv)?) {
            return Err(invalid("invalid program inventory or digest"));
        }
        if inv.compiler != env!("PORT_SHADER_BUILD") {
            return Err(invalid(
                "shader compiler build differs from program inventory",
            ));
        }
        let target = crate::native::parse_target(&inv.target).map_err(invalid)?;
        if target_name(target) != inv.target || !target.matches_compile_profile(&inv.toolchain) {
            return Err(invalid("inconsistent program target and build tools"));
        }
        for (label, p) in &inv.programs {
            p.request.validate().map_err(invalid)?;
            if &p.request.label != label {
                return Err(invalid("program label mismatch"));
            }
            check_digest(&p.msl_sha256)?;
            let bytes = libraries
                .get(&p.metallib_sha256)
                .ok_or_else(|| invalid("missing program bytes"))?;
            check_library(target, p, bytes).map_err(|e| invalid(format!("{label}: {e}")))?;
        }
        Ok(Self {
            index,
            target,
            libraries,
        })
    }

    /// Create a new directory. Write the index last so interrupted copies have
    /// no valid entry point. Always reopen the result from the destination.
    pub fn export(&self, root: &Path) -> io::Result<()> {
        fs::create_dir(root)?;
        for (id, bytes) in &self.libraries {
            super::put(root, &format!("{id}.metallib"), bytes)?;
        }
        super::put(root, INDEX, &json(&self.index)?)?;
        if Self::open(root)?.id() != self.id() {
            return Err(invalid("program inventory changed during export"));
        }
        Ok(())
    }

    pub fn open(root: &Path) -> io::Result<Self> {
        let files = names(root)?;
        let index: Index = parse(&read(root, INDEX)?)?;
        let mut expected = BTreeSet::from([INDEX.to_string()]);
        let mut libraries = BTreeMap::new();
        for p in index.inventory.programs.values() {
            let key = &p.metallib_sha256;
            if expected.insert(format!("{key}.metallib")) {
                libraries.insert(key.clone(), read_blob(root, key, "metallib")?);
            }
        }
        if expected != files {
            return Err(invalid("unexpected files in Metal program package"));
        }
        Self::checked(index, libraries)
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

    /// Rebuild each original on the build host, including the declared host
    /// interface and specialization payload. Requires the same SDK and flags.
    pub fn verify_rebuild(
        &self,
        load_validated: impl FnMut(&str) -> io::Result<Vec<u8>>,
    ) -> io::Result<()> {
        let inv = self.inventory();
        let groups = inv
            .programs
            .values()
            .map(|p| p.request.clone())
            .collect::<Vec<_>>();
        let tools = MetalToolchain::discover(self.target).map_err(invalid)?;
        let (other, _) = Self::build(&groups, &tools, inv.validation.clone(), load_validated)?;
        if other.id() != self.id() || other.libraries != self.libraries {
            return Err(invalid(
                "rebuilt Vulkan programs differ from the recorded package",
            ));
        }
        Ok(())
    }

    /// Only return a hit for the complete original request. Stage order, entry
    /// names, source digests and specialization payloads all participate.
    pub fn lookup(&self, request: &Group) -> io::Result<(&Program, &[u8])> {
        let p = self
            .inventory()
            .programs
            .get(&request.label)
            .filter(|p| p.request == *request)
            .ok_or_else(|| invalid(format!("missing exact program {:?}", request.label)))?;
        Ok((p, &self.libraries[&p.metallib_sha256]))
    }

    /// Open the exact library and verify every required function on the device.
    /// Hosts must still implement the recorded resource and dispatch interface.
    #[cfg(feature = "metal")]
    pub fn load(
        &self,
        device: &objc2::runtime::ProtocolObject<dyn objc2_metal::MTLDevice>,
        request: &Group,
    ) -> io::Result<objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2_metal::MTLLibrary>>>
    {
        self.target.check_runtime().map_err(invalid)?;
        let (p, bytes) = self.lookup(request)?;
        let library = program::load_library(device, bytes).map_err(invalid)?;
        program::check_functions(&library, &p.functions).map_err(invalid)?;
        Ok(library)
    }

    /// Probe the actual PSOs without shader source. This does not execute a
    /// command or imply that MoltenVK implements the recorded interface.
    #[cfg(feature = "metal")]
    pub fn link(
        &self,
        device: &objc2::runtime::ProtocolObject<dyn objc2_metal::MTLDevice>,
        request: &Group,
    ) -> io::Result<()> {
        self.target.check_runtime().map_err(invalid)?;
        let (p, bytes) = self.lookup(request)?;
        let library = program::load_library(device, bytes).map_err(invalid)?;
        program::link(
            device,
            &library,
            request.link_model().map_err(invalid)?,
            &p.functions,
            &p.interface,
        )
        .map_err(invalid)
    }
}
