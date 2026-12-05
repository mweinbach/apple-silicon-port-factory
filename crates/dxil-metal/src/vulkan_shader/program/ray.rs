//! KHR ray shader programs for a separately bound Metal compute host.
//! See [the ABI and reproduction guide](ray/README.md). Inputs must already
//! have passed Vulkan environment validation with their actual features.
use super::{Failure, Function, FunctionKind, Stage, Translation};
use crate::hash::hash128;
use serde::{Deserialize, Serialize};
use spirv::{BuiltIn, Capability as Cap, ExecutionModel as Model, Op, StorageClass as Sc};
use std::collections::{BTreeMap as Map, BTreeSet as Set};
use std::fmt::Write as _;
use Model::*;

mod abi;
#[cfg(feature = "metal")]
mod bindings;
#[cfg(feature = "metal")]
pub use bindings::*;
mod cfg;
#[cfg(feature = "metal")]
mod device;
mod emit;
mod ir;
mod layout;
mod memory;
mod ops;
mod stages;

pub use abi::*;
#[cfg(feature = "metal")]
pub use device::{link, pipeline};
use ir::{Block, Func, Inst, Module, Ty};
pub use layout::Layout;
type Id = u32;
type Result<T> = std::result::Result<T, Failure>;
fn invalid(s: impl Into<String>) -> Failure {
    Failure::Invalid(format!("ray program: {}", s.into()))
}
fn unsupported(s: impl Into<String>) -> Failure {
    Failure::Unsupported(format!("ray program: {}", s.into()))
}
fn ensure(ok: bool, s: impl Into<String>) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(invalid(s))
    }
}

/// A hit table record. An intersection stage selects AABB geometry.
/// Indices refer to the original stage slice, starting at zero.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HitGroup {
    pub closest: Option<usize>,
    pub any: Option<usize>,
    pub intersection: Option<usize>,
}

/// A fixed shader binding table. The first input is ray generation. Repeated
/// indices reuse a shader body while retaining separate record data.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Groups {
    pub miss: Vec<usize>,
    pub hit: Vec<HitGroup>,
    pub callable: Vec<usize>,
}

/// Raygen first, then miss/closest-hit/callable in per-kind record order.
/// An optional any-hit and/or intersection immediately follows its closest
/// hit. Use [translate_groups] for shared stages or omitted closest-hit.
/// A lone self-contained non-raygen stage uses the invocation buffer ABI.
pub fn translate(stages: &[Stage<'_>]) -> Result<Translation> {
    if let [stage] = stages {
        if stage.model != Some(RayGenerationKHR) {
            return compile(stages, None);
        }
    }
    let mut groups = Groups::default();
    let mut i = 1;
    while i < stages.len() {
        match stages[i].model {
            Some(MissKHR) => groups.miss.push(i),
            Some(CallableKHR) => groups.callable.push(i),
            Some(ClosestHitKHR) => {
                let mut h = HitGroup {
                    closest: Some(i),
                    ..Default::default()
                };
                if stages.get(i + 1).and_then(|s| s.model) == Some(AnyHitKHR) {
                    i += 1;
                    h.any = Some(i);
                }
                if stages.get(i + 1).and_then(|s| s.model) == Some(IntersectionKHR) {
                    i += 1;
                    h.intersection = Some(i);
                }
                groups.hit.push(h);
            }
            _ => {
                return Err(unsupported(
                    "expected miss, closest-hit group or callable after ray generation",
                ))
            }
        }
        i += 1;
    }
    translate_groups(stages, &groups)
}

pub fn translate_groups(stages: &[Stage<'_>], groups: &Groups) -> Result<Translation> {
    compile(stages, Some(groups))
}

fn compile(stages: &[Stage<'_>], groups: Option<&Groups>) -> Result<Translation> {
    ensure(
        (1..=64).contains(&stages.len()),
        "expected 1..64 ray entries",
    )?;
    let modules: Vec<_> = stages
        .iter()
        .enumerate()
        .map(|(i, s)| Module::parse(i, s))
        .collect::<Result<_>>()?;
    let interface = Interface::build(stages, &modules, groups)?;
    let function = interface.function()?;
    let msl = stages::emit(&modules, &interface, &function.name)?;
    let interface = serde_json::to_value(interface).map_err(|e| invalid(e.to_string()))?;
    Ok(Translation {
        msl,
        functions: vec![function],
        interface,
    })
}

#[cfg(test)]
mod tests;
