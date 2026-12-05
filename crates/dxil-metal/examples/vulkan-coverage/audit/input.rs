//! Enumerate before asking a frontend about support. A damaged tail must
//! neither erase an earlier declaration nor manufacture a valid module.

use super::report::Module;
use dxil_metal::{
    spirv_metal::{SPIRV_MAGIC_BE, SPIRV_MAGIC_LE},
    ShaderStage,
};
use serde::{Deserialize, Serialize};
use spirv::{ExecutionModel, Op};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub use dxil_metal::vulkan_store::digest as sha256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    pub root: usize,
    pub path: String,
}

#[derive(Debug, Serialize)]
pub struct Root {
    pub input: String,
    pub candidates: usize,
    pub other_files: usize,
    pub manifest_sha256: Option<String>,
}

pub struct Inventory {
    pub roots: Vec<Root>,
    pub modules: Vec<Module>,
    pub errors: Vec<String>,
}

fn read_candidate(file: &Path, include_any: bool) -> Result<Option<Vec<u8>>, String> {
    let mut f = fs::File::open(file).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    let named = file
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("spv") || s.eq_ignore_ascii_case("spirv"));
    if !include_any && !named {
        f.by_ref()
            .take(4)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if ![SPIRV_MAGIC_LE.to_le_bytes(), SPIRV_MAGIC_BE.to_le_bytes()]
            .iter()
            .any(|magic| bytes == magic)
        {
            return Ok(None);
        }
    }
    f.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    Ok(Some(bytes))
}

fn files(root: &Path, errors: &mut Vec<String>) -> Vec<PathBuf> {
    let mut pending = vec![root.to_owned()];
    let mut files = Vec::new();
    while let Some(path) = pending.pop() {
        let mut visit = || -> Result<(), String> {
            let meta = fs::metadata(&path).map_err(|e| e.to_string())?;
            if meta.is_file() {
                files.push(path.clone());
            } else if meta.is_dir() {
                if path != root && path.is_symlink() {
                    return Err("directory symlink skipped, supply its target explicitly".into());
                }
                for item in fs::read_dir(&path).map_err(|e| e.to_string())? {
                    match item {
                        Ok(item) => pending.push(item.path()),
                        Err(e) => errors.push(format!("{}: {e}", path.display())),
                    }
                }
            } else {
                return Err("not a regular file or directory".into());
            }
            Ok(())
        };
        if let Err(e) = visit() {
            errors.push(format!("{}: {e}", path.display()));
        }
    }
    files.sort_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    files
}

pub fn scan(
    inputs: &[PathBuf],
    all_files: bool,
    mut inspect: impl FnMut(&str, &[u8]) -> Module,
) -> Inventory {
    let mut roots = Vec::new();
    let mut modules = BTreeMap::new();
    let mut errors = Vec::new();
    for (root, input) in inputs.iter().enumerate() {
        let start = errors.len();
        let mut report = Root {
            input: input.display().to_string(),
            candidates: 0,
            other_files: 0,
            manifest_sha256: None,
        };
        let mut manifest = String::new();
        for path in files(input, &mut errors) {
            let explicit = input == &path;
            let relative = if explicit {
                Path::new(path.file_name().unwrap())
            } else {
                path.strip_prefix(input).unwrap()
            };
            let Some(name) = relative.to_str() else {
                errors.push(format!(
                    "non-UTF-8 path {relative:?} in {}",
                    input.display()
                ));
                continue;
            };
            let bytes = match read_candidate(&path, explicit || all_files) {
                Ok(Some(b)) => b,
                Ok(None) => {
                    report.other_files += 1;
                    continue;
                }
                Err(e) => {
                    errors.push(format!("{}: {e}", path.display()));
                    continue;
                }
            };
            report.candidates += 1;
            let digest = sha256(&bytes);
            // Sorted shasum-style lines, relative to the supplied input.
            if name.contains(['\\', '\n']) {
                manifest.push('\\');
            }
            manifest.push_str(&digest);
            manifest.push_str("  ");
            manifest.push_str(&name.replace('\\', "\\\\").replace('\n', "\\n"));
            manifest.push('\n');
            modules
                .entry(digest.clone())
                .or_insert_with(|| inspect(&digest, &bytes))
                .paths
                .push(Location {
                    root,
                    path: name.into(),
                });
        }
        if report.candidates == 0 {
            errors.push(format!("{}: no SPIR-V candidates", input.display()));
        }
        if errors.len() == start {
            report.manifest_sha256 = Some(sha256(manifest.as_bytes()));
        }
        roots.push(report);
    }
    Inventory {
        roots,
        modules: modules.into_values().collect(),
        errors,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryPoint {
    pub instruction: String,
    pub execution_model: Option<u32>,
    pub model: String,
    pub id: u32,
    pub name: String,
}

impl EntryPoint {
    pub fn ordinary(&self) -> bool {
        matches!(
            self.stage(),
            Some(ShaderStage::Vertex | ShaderStage::Fragment | ShaderStage::Compute)
        )
    }

    pub fn stage(&self) -> Option<ShaderStage> {
        use ExecutionModel as E;
        use ShaderStage as S;
        Some(match E::from_u32(self.execution_model?)? {
            E::Vertex => S::Vertex,
            E::Fragment => S::Fragment,
            E::GLCompute => S::Compute,
            E::TessellationControl => S::Hull,
            E::TessellationEvaluation => S::Domain,
            E::Geometry => S::Geometry,
            E::MeshEXT | E::MeshNV => S::Mesh,
            E::TaskEXT | E::TaskNV => S::Amplification,
            E::RayGenerationKHR => S::RayGeneration,
            E::IntersectionKHR => S::Intersection,
            E::AnyHitKHR => S::AnyHit,
            E::ClosestHitKHR => S::ClosestHit,
            E::MissKHR => S::Miss,
            E::CallableKHR => S::Callable,
            E::Kernel => return None,
        })
    }
}

pub struct Binary {
    pub words: Vec<u32>,
    pub big_endian: bool,
    pub points: Vec<EntryPoint>,
    pub problems: Vec<String>,
}

fn literal(words: &[u32]) -> Result<String, String> {
    let mut bytes = Vec::new();
    for word in words {
        let b = word.to_le_bytes();
        if let Some(end) = b.iter().position(|&c| c == 0) {
            if b[end..].iter().any(|&c| c != 0) {
                return Err("nonzero entry name padding".into());
            }
            bytes.extend_from_slice(&b[..end]);
            return String::from_utf8(bytes).map_err(|e| e.to_string());
        }
        bytes.extend_from_slice(&b);
    }
    Err("unterminated entry name".into())
}

fn point(op: Op, operands: &[u32]) -> Result<EntryPoint, String> {
    let (instruction, execution_model, model, tail) = if op == Op::GraphEntryPointARM {
        ("OpGraphEntryPointARM", None, "GraphARM".into(), operands)
    } else {
        let (&id, tail) = operands.split_first().ok_or("missing execution model")?;
        let name = ExecutionModel::from_u32(id)
            .map_or_else(|| format!("Unknown({id})"), |m| format!("{m:?}"));
        ("OpEntryPoint", Some(id), name, tail)
    };
    let (&id, tail) = tail.split_first().ok_or("missing entry id")?;
    Ok(EntryPoint {
        instruction: instruction.into(),
        execution_model,
        model,
        id,
        name: literal(tail)?,
    })
}

impl Binary {
    pub fn read(bytes: &[u8]) -> Self {
        let big_endian = bytes.starts_with(&SPIRV_MAGIC_BE.to_le_bytes());
        let read = if big_endian {
            u32::from_be_bytes
        } else {
            u32::from_le_bytes
        };
        let words = bytes
            .chunks_exact(4)
            .map(|b| read(b.try_into().unwrap()))
            .collect();
        let mut b = Self {
            words,
            big_endian,
            points: vec![],
            problems: vec![],
        };
        if b.words.len() < 5 || b.words[0] != SPIRV_MAGIC_LE {
            b.problems.push("missing SPIR-V header or magic".into());
            return b;
        }
        if !bytes.len().is_multiple_of(4) {
            b.problems.push("trailing partial word".into());
        }
        let mut at = 5;
        while let Some(&first) = b.words.get(at) {
            let len = (first >> 16) as usize;
            if len == 0 || len > b.words.len() - at {
                b.problems
                    .push(format!("bad instruction length {len} at word {at}"));
                break;
            }
            if let Some(op @ (Op::EntryPoint | Op::GraphEntryPointARM)) =
                Op::from_u32(first & 0xffff)
            {
                match point(op, &b.words[at + 1..at + len]) {
                    Ok(p) => b.points.push(p),
                    Err(e) => b.problems.push(format!("{op:?} at word {at}: {e}")),
                }
            }
            at += len;
        }
        b
    }

    pub fn encode(&self, words: &[u32]) -> Vec<u8> {
        let write = if self.big_endian {
            u32::to_be_bytes
        } else {
            u32::to_le_bytes
        };
        words.iter().copied().flat_map(write).collect()
    }
}
