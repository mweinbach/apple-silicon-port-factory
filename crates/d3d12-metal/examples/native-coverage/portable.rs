//! Portable stage records carry the original bytes and stage-specific options.
//! Each guest checks its own ABI before the common strict library checks.
use crate::{
    report::{Blocker, Category, Check, Key, Phase, Recipe, Stage},
    requests::{blob, Blobs},
};
use dxil_metal::{
    hash::hash128,
    manifest::{ManifestEntry, ManifestKind},
    CompiledShader, Error, ShaderPipeline,
};
use std::sync::Arc;

pub struct Source<'a, T> {
    pub bytes: &'a [u8],
    pub translation: T,
    request: ManifestEntry,
}

pub fn stage<'a, T>(
    row: &mut Recipe,
    blobs: &'a Blobs,
    name: &'static str,
    request: ManifestEntry,
    translate: impl FnOnce(&mut Stage, &[u8]) -> Result<T, Blocker>,
) -> Result<Source<'a, T>, Blocker> {
    let mut info = Stage::new(name, Key(request.dxil_hash));
    info.request_key = Some(Key(request.key));
    info.expected_stage = request.expected_stage;
    info.optimize = match &request.kind {
        ManifestKind::Sm13 { optimize } | ManifestKind::OpenGl { optimize } => Some(*optimize),
        _ => None,
    };
    let result: Result<_, Blocker> = (|| {
        let bytes = blob(blobs, request.dxil_hash)?;
        let translation = translate(&mut info, bytes)?;
        Ok(Source {
            bytes,
            translation,
            request,
        })
    })();
    info.blocker = result.as_ref().err().cloned().map(|b| b.at(name));
    row.stages.push(info);
    result
}

// Probe every original stage, even if a partner fails. An invalid input
// must not be hidden behind a translator decline.
pub fn check_inputs(row: &mut Recipe) -> Result<(), Blocker> {
    row.group_key = row.stage_group_key();
    let first = row.first_failure();
    row.inputs_verified = !first.as_ref().is_some_and(|b| b.phase == Phase::Input);
    if row.inputs_verified {
        row.translation = Check::Failed;
    }
    first.map_or(Ok(()), Err)
}

impl<T> Source<'_, T> {
    pub fn build(
        &self,
        pipe: &ShaderPipeline,
        info: &mut Stage,
        verify: impl FnOnce(&CompiledShader, &str) -> Result<bool, Error>,
    ) -> Result<Arc<CompiledShader>, Blocker> {
        let fail = |e| Blocker::compiler(Phase::Metallib, e).at(info.stage);
        let s = self
            .request
            .compile_portable(pipe, self.bytes)
            .map_err(fail)?;
        if !s.metallib.starts_with(b"MTLB")
            || Some(s.producer.as_str()) != info.producer
            || Some(s.stage) != info.expected_stage
            || s.reflection.stage != s.stage
            || Some(s.function_name.as_str()) != info.metal_entry.as_deref()
            || s.reflection.function_name != s.function_name
            || !verify(&s, pipe.converter_fingerprint()).map_err(|e| {
                Blocker::new(Category::Error, Phase::Metallib, e.to_string()).at(info.stage)
            })?
        {
            return Err(Blocker::new(
                Category::Error,
                Phase::Metallib,
                "portable library differs from translated request",
            )
            .at(info.stage));
        }
        info.artifact_key = Some(Key(s.key));
        info.metallib_hash = Some(Key(hash128(&s.metallib)));
        Ok(s)
    }
}
