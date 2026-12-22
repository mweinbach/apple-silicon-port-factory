//! Vulkan tessellation for an explicit Metal 4 host.
//!
//! The control kernel consumes the previous vertex stage's assembled patches. An
//! object function counts each patch's primitives and a mesh function subdivides and
//! evaluates them. [`translate_pipeline`] moves the vertex and control stages into the
//! object function too. See [the host ABI](tessellation/README.md). Neither entry has the ABI of
//! a standalone shader passed to the stock Vulkan module bridge.

use super::{ExecutionModel as Model, Failure, Function, FunctionKind, Stage, Translation};

mod abi;
mod emit;
#[cfg(feature = "metal")]
mod host;
mod import;
mod mesh;
#[cfg(feature = "metal")]
mod metal;
mod phases;
#[cfg(test)]
mod tests;

pub use abi::*;
pub use mesh::{Meshlets, PipelineStages, VertexArgument, VertexStage, DRAW};
#[cfg(feature = "metal")]
pub use host::{Argument, BoundDraw, PatchBuffers};
#[cfg(feature = "metal")]
pub use metal::{configure_mesh, link};

type Result<T> = std::result::Result<T, Failure>;
fn invalid(why: impl Into<String>) -> Failure {
    Failure::Invalid(why.into())
}
fn unsupported(why: impl Into<String>) -> Failure {
    Failure::Unsupported(why.into())
}

/// Translate a control stage, an evaluation stage, or the ordered pair.
/// As elsewhere in `program`, the caller validates the original module for
/// Vulkan first. No source file, previous pipeline or sample state is used.
pub fn translate(stages: &[Stage<'_>]) -> Result<Translation> {
    use Model::{TessellationControl as C, TessellationEvaluation as E};
    let (control, evaluation) = match stages {
        [c] if c.model == Some(C) => (Some(c), None),
        [e] if e.model == Some(E) => (None, Some(e)),
        [c, e] if c.model == Some(C) && e.model == Some(E) => (Some(c), Some(e)),
        _ => {
            return Err(unsupported(
                "expected control, evaluation, or control then evaluation",
            ))
        }
    };
    let control = control.map(import::read).transpose()?;
    let evaluation = evaluation.map(import::read).transpose()?;
    let modes = control
        .as_ref()
        .map_or_else(Modes::default, import::Source::modes)
        .merge(
            evaluation
                .as_ref()
                .map_or_else(Modes::default, import::Source::modes),
        )?;
    let mut msl = String::from("#include <metal_stdlib>\n#include <simd/simd.h>\n");
    let control = control
        .map(|s| Ok(emit::control(import::lower(s, modes)?, &mut msl)?.1))
        .transpose()?;
    let evaluation = evaluation
        .map(|s| {
            let (wrapper, layout) = emit::evaluation(import::lower(s, modes)?, &mut msl)?;
            mesh::buffers(&mut msl, &wrapper, &layout)?;
            Ok(layout)
        })
        .transpose()?;
    let interface = Interface::new(control, evaluation)?;
    Ok(Translation {
        msl,
        functions: interface.functions(),
        interface: serde_json::to_value(interface).map_err(|e| invalid(e.to_string()))?,
    })
}

/// Translate the evaluation stage of a `[control, evaluation]` pair into a
/// pure-compute Metal 4 kernel (`pf_tess_evaluate_cs_*`) that preserves Vulkan
/// clip-space Y and packs selected `Position`/`Location(n)` outputs into the
/// destination word buffer, plus a matching Metal 4 fetch vertex shader
/// (`pf_tess_fetch_*`).
pub(crate) fn translate_evaluation_compute(stages: &[Stage<'_>]) -> Result<Translation> {
    evaluation_program(stages, None).map(|(t, _)| t)
}

/// [`translate_evaluation_compute`], and also an object and mesh function that run
/// `vertex`, control and evaluation in one render pipeline. The vertex stage's buffer
/// slots from `fixed` keep their positions.
pub(crate) fn translate_pipeline(
    stages: &[Stage<'_>],
    vertex: &VertexStage,
    fixed: u32,
) -> Result<(Translation, PipelineStages)> {
    let (t, stages) = evaluation_program(stages, Some((vertex, fixed)))?;
    Ok((t, stages.expect("requested object and mesh functions")))
}

fn evaluation_program(
    stages: &[Stage<'_>],
    pipeline: Option<(&VertexStage, u32)>,
) -> Result<(Translation, Option<PipelineStages>)> {
    use Model::{TessellationControl as C, TessellationEvaluation as E};
    let [c, e] = stages else {
        return Err(unsupported(
            "tessellation evaluation expects [control, evaluation]",
        ));
    };
    if c.model != Some(C) || e.model != Some(E) {
        return Err(unsupported(
            "tessellation evaluation expects [control, evaluation]",
        ));
    }
    let control = import::read(c)?;
    let evaluation = import::read(e)?;
    let modes = control.modes().merge(evaluation.modes())?;
    let mut msl = String::from("#include <metal_stdlib>\n#include <simd/simd.h>\n");
    let (wrapper, layout) =
        emit::evaluation_compute(import::lower(evaluation, modes)?, &mut msl)?;
    let mut functions = vec![layout.compute_eval_function(), layout.fetch_function()];
    let stages = pipeline
        .map(|(vertex, fixed)| {
            let (cw, cl) = emit::control_object(import::lower(control, modes)?, &mut msl)?;
            mesh::pipeline(&mut msl, vertex, (&cw, &cl), (&wrapper, &layout), fixed)
        })
        .transpose()?;
    if let Some(s) = &stages {
        functions.extend([s.object.clone(), s.mesh.clone()]);
    }
    let interface = Interface::new(None, Some(layout))?;
    Ok((
        Translation {
            msl,
            functions,
            interface: serde_json::to_value(interface).map_err(|e| invalid(e.to_string()))?,
        },
        stages,
    ))
}
