//! SPIR-V stages that need a Metal pipeline layout of their own.
//!
//! A source entry can require several Metal functions. Keep their host
//! interface with the code. A library built for one of these interfaces
//! must never be sent to the ordinary Vulkan module bridge on its own.

use super::{instructions, Failure};
use serde::{Deserialize, Serialize};
pub use spirv::ExecutionModel;
use spirv::Op;
use std::collections::BTreeSet;

#[cfg(feature = "metal")]
mod device;
pub mod geometry;
mod group;
pub mod mesh;
#[cfg(feature = "metal")]
pub mod metal4;
pub mod ray;
pub mod tensor;
pub mod tessellation;
mod translate;
#[cfg(feature = "metal")]
pub use device::{check_functions, link, load_library};
pub use group::{Group, Input};
pub use translate::{prepare_ordinary, translate};

/// A Vulkan-validated original module and the entry requested by the caller.
/// Graph entries have no SPIR-V execution model. Specialization pairs hold
/// the original constant IDs and 32-bit payloads.
#[derive(Clone, Copy, Debug)]
pub struct Stage<'a> {
    pub words: &'a [u32],
    pub model: Option<ExecutionModel>,
    pub entry: &'a str,
    pub specialization: &'a [(u32, u32)],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FunctionKind {
    Vertex,
    Fragment,
    Kernel,
    Object,
    Mesh,
    Visible,
    Intersection,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Function {
    pub name: String,
    pub kind: FunctionKind,
}

/// One Metal translation unit and the versioned host interface required to
/// use it. Each backend documents and exports its own interface schema.
#[derive(Clone, Debug)]
pub struct Translation {
    pub msl: String,
    pub functions: Vec<Function>,
    pub interface: serde_json::Value,
}

pub(crate) fn check_names(functions: &[Function]) -> Result<(), Failure> {
    if functions.is_empty() {
        return Err(Failure::Invalid("program has no exported functions".into()));
    }
    let mut names = BTreeSet::new();
    for f in functions {
        if f.name.is_empty() || f.name.contains('\0') || !names.insert(&f.name) {
            return Err(Failure::Invalid(format!(
                "invalid or duplicate Metal export {:?}",
                f.name
            )));
        }
    }
    Ok(())
}

pub(crate) fn check_interface(interface: &serde_json::Value) -> Result<(), Failure> {
    let valid = interface
        .get("schema")
        .and_then(|s| s.as_str())
        .is_some_and(|name| !name.trim().is_empty());
    if !valid {
        return Err(Failure::Invalid("missing program interface schema".into()));
    }
    Ok(())
}

/// Enumerate by instruction, including ARM graph programs without an
/// OpEntryPoint. Do not infer an execution model from a filename.
pub fn entries(words: &[u32]) -> Result<Vec<(Option<ExecutionModel>, String)>, Failure> {
    Ok(declarations(&instructions(words)?, words[3])?
        .into_iter()
        .map(|(model, _, name)| (model, name))
        .collect())
}

pub(super) fn declarations(
    insts: &[super::Instruction<'_>],
    bound: u32,
) -> Result<Vec<(Option<ExecutionModel>, u32, String)>, Failure> {
    let mut names = BTreeSet::new();
    let mut result = Vec::new();
    for inst in insts {
        let (model, id, tail) = match (inst.op, inst.args()) {
            (Some(Op::EntryPoint), [tag, id, tail @ ..]) => {
                let model = ExecutionModel::from_u32(*tag)
                    .ok_or_else(|| Failure::Unsupported(format!("SPIR-V execution model {tag}")))?;
                (Some(model), *id, tail)
            }
            (Some(Op::GraphEntryPointARM), [id, tail @ ..]) => (None, *id, tail),
            (Some(Op::EntryPoint | Op::GraphEntryPointARM), _) => {
                return Err(Failure::Invalid("truncated SPIR-V entry".into()));
            }
            _ => continue,
        };
        if id == 0 || id >= bound {
            return Err(Failure::Invalid("SPIR-V entry ID outside bound".into()));
        }
        let mut bytes = Vec::new();
        let mut terminated = false;
        for word in tail {
            let octets = word.to_le_bytes();
            if let Some(end) = octets.iter().position(|b| *b == 0) {
                if octets[end..].iter().any(|b| *b != 0) {
                    return Err(Failure::Invalid("nonzero entry name padding".into()));
                }
                bytes.extend_from_slice(&octets[..end]);
                terminated = true;
                break;
            }
            bytes.extend_from_slice(&octets);
        }
        if !terminated {
            return Err(Failure::Invalid("unterminated SPIR-V entry name".into()));
        }
        let name = String::from_utf8(bytes)
            .map_err(|_| Failure::Invalid("non-UTF-8 SPIR-V entry name".into()))?;
        if !names.insert((model, name.clone())) {
            return Err(Failure::Invalid(format!("duplicate SPIR-V entry {name:?}")));
        }
        result.push((model, id, name));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_models_and_graphs_without_treating_interface_ids_as_text() {
        let mut words = vec![super::super::SPIRV_MAGIC_LE, 0x10600, 0, 6, 0];
        let name = u32::from_le_bytes(*b"main");
        for model in [0, 4] {
            words.extend([
                6 << 16 | Op::EntryPoint as u32,
                model,
                1 + model,
                name,
                0,
                3,
            ]);
        }
        let mut graph = words[..5].to_vec();
        graph.extend([5 << 16 | Op::GraphEntryPointARM as u32, 2, name, 0, 4]);
        assert_eq!(entries(&graph).unwrap(), [(None, "main".into())]);
        assert_eq!(
            entries(&words).unwrap(),
            [
                (Some(ExecutionModel::Vertex), "main".into()),
                (Some(ExecutionModel::Fragment), "main".into())
            ]
        );
        words[12] = 0;
        assert!(matches!(entries(&words), Err(Failure::Invalid(_))));
        for bad in [
            vec![0],
            vec![2, name],
            vec![6, name, 0],
            vec![2, 0xff],
            vec![2, 0x0100],
        ] {
            graph.truncate(5);
            graph.push(((bad.len() + 1) as u32) << 16 | Op::GraphEntryPointARM as u32);
            graph.extend(bad);
            assert!(matches!(entries(&graph), Err(Failure::Invalid(_))));
        }
    }
}
