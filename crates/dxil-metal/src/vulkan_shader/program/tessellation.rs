//! Vulkan tessellation for an explicit Metal patch host.
//!
//! The kernel consumes the previous vertex stage's assembled patches. The
//! fixed-function Metal tessellator feeds the evaluation vertex function.
//! See [the host ABI](tessellation/README.md). Neither entry has the ABI of
//! a standalone shader passed to the stock Vulkan module bridge.

use super::{ExecutionModel as Model, Failure, Function, FunctionKind, Stage, Translation};

mod abi;
mod emit;
#[cfg(feature = "metal")]
mod host;
mod import;
#[cfg(feature = "metal")]
mod metal;
mod phases;
#[cfg(test)]
mod tests;

pub use abi::*;
#[cfg(feature = "metal")]
pub use host::{Argument, BoundDraw, PatchBuffers};
#[cfg(feature = "metal")]
pub use metal::{configure_render, link};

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
    translate_with(stages, false)
}

/// Extended translation for `vulkan-metal` that additionally permits
/// `SpacingFractionalEven` and `SpacingFractionalOdd` while leaving the strict
/// `vulkan-tessellation/v1` [`translate`] contract unchanged.
pub(crate) fn translate_vulkan(stages: &[Stage<'_>]) -> Result<Translation> {
    translate_with(stages, true)
}

fn translate_with(stages: &[Stage<'_>], allow_fractional: bool) -> Result<Translation> {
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
    let reader = if allow_fractional {
        import::read_extended
    } else {
        import::read
    };
    let control = control.map(reader).transpose()?;
    let evaluation = evaluation.map(reader).transpose()?;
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
        .map(|s| emit::stage(import::lower(s, modes)?, true, &mut msl))
        .transpose()?;
    let evaluation = evaluation
        .map(|s| emit::stage(import::lower(s, modes)?, false, &mut msl))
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
/// downstream `geometry` input record buffer.
pub(crate) fn translate_evaluation_compute(stages: &[Stage<'_>]) -> Result<Translation> {
    use Model::{TessellationControl as C, TessellationEvaluation as E};
    let [c, e] = stages else {
        return Err(unsupported(
            "compute tessellation evaluation expects [control, evaluation]",
        ));
    };
    if c.model != Some(C) || e.model != Some(E) {
        return Err(unsupported(
            "compute tessellation evaluation expects [control, evaluation]",
        ));
    }
    let control = import::read_extended(c)?;
    let evaluation = import::read_extended(e)?;
    let modes = control.modes().merge(evaluation.modes())?;
    let mut msl = String::from("#include <metal_stdlib>\n#include <simd/simd.h>\n");
    let eval_layout = emit::stage_eval_compute(import::lower(evaluation, modes)?, &mut msl)?;
    let eval_fn = eval_layout.compute_eval_function();
    let interface = Interface::new(None, Some(eval_layout))?;
    Ok(Translation {
        msl,
        functions: vec![eval_fn],
        interface: serde_json::to_value(interface).map_err(|e| invalid(e.to_string()))?,
    })
}
