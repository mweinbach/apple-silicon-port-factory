//! Native Vulkan geometry programs with a separate Metal host.
//!
//! See [the draw contract](geometry/README.md). The caller validates each
//! original module for Vulkan first. A standalone geometry entry produces a
//! stream and draw arguments. Supplying a fragment adds a render pipeline.
//! An optional pure vertex entry runs on assembled attributes before expansion.

mod body;
mod emit;
mod import;
mod interface;
mod layout;
#[cfg(feature = "metal")]
mod metal;
mod types;

use super::{ExecutionModel as Model, Failure, Function, FunctionKind, Stage, Translation};
use crate::vulkan_store::digest;
pub use interface::*;
#[cfg(feature = "metal")]
pub use metal::{link, Bound, Pipelines};

type Result<T> = std::result::Result<T, Failure>;

fn invalid(message: impl Into<String>) -> Failure {
    Failure::Invalid(format!("geometry: {}", message.into()))
}

fn unsupported(message: impl Into<String>) -> Failure {
    Failure::Unsupported(format!("geometry: {}", message.into()))
}

/// Accept G, G/F, V/G or V/G/F in pipeline order. The host provides assembled
/// records at the first boundary, including duplicated vertices for strips.
pub fn translate(stages: &[Stage<'_>]) -> Result<Translation> {
    use Model::*;
    let models: Vec<_> = stages.iter().map(|s| s.model).collect();
    if !matches!(
        models.as_slice(),
        [Some(Geometry)]
            | [Some(Vertex), Some(Geometry)]
            | [Some(Geometry), Some(Fragment)]
            | [Some(Vertex), Some(Geometry), Some(Fragment)]
    ) {
        return Err(unsupported("expected [vertex,] geometry [, fragment]"));
    }
    let mut resources = Resources::default();
    let mut compiled = Vec::new();
    for stage in stages {
        let module = import::read(*stage)?;
        compiled.push(emit::stage(&module, compiled.last(), &mut resources)?);
    }
    let modes = compiled
        .iter()
        .find_map(|s| s.modes)
        .ok_or_else(|| invalid("geometry modes"))?;
    let mut interface = Interface::new(
        modes,
        compiled.iter().map(|s| s.info.clone()).collect(),
        resources,
    )?;
    let source = emit::program(&compiled, &interface)?;
    interface.template_sha256 = digest(source.as_bytes());
    let functions = interface.functions()?;
    let mut msl = source;
    for f in &functions {
        msl = msl.replace(symbol(f.kind), &f.name);
    }
    Ok(Translation {
        msl,
        functions,
        interface: serde_json::to_value(interface).map_err(|e| invalid(e.to_string()))?,
    })
}

fn symbol(kind: FunctionKind) -> &'static str {
    match kind {
        FunctionKind::Kernel => "pf_geometry_expand",
        FunctionKind::Vertex => "pf_geometry_fetch",
        FunctionKind::Fragment => "pf_geometry_shade",
        _ => unreachable!("geometry exports only compute, vertex and fragment"),
    }
}

#[cfg(test)]
mod tests;
