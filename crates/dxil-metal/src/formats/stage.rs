//! SM1–3 and OpenGL share the runtime's native stage cache, including helper
//! selection and exact reads during playback. Neither route uses MSC.

use super::*;
use crate::{CacheConfig, CompilerPolicy};
use std::sync::Arc;

pub(super) struct Compiler<'a> {
    supplied: Option<&'a ShaderPipeline>,
    read_only: bool,
    pub target: Option<MetalTarget>,
    pub policy: CompilerPolicy,
    pub backend: Option<BackendKind>,
}

impl<'a> Compiler<'a> {
    pub fn new(
        supplied: Option<&'a ShaderPipeline>,
        target: Option<MetalTarget>,
        read_only: bool,
    ) -> Result<Self, Error> {
        let policy = match supplied {
            Some(p) => p.policy(),
            None if std::env::var_os("PORT_SHADER_COMPILER").is_some() => {
                CompilerPolicy::from_env()?
            }
            None => CompilerPolicy::Native,
        };
        if policy == CompilerPolicy::Msc {
            return Err(Error::Unsupported(
                "SM1–3 and OpenGL require a native or prefer-native pipeline. Check PORT_SHADER_COMPILER".into(),
            ));
        }
        let target = match target {
            None if !read_only => Some(native::native_target()?),
            other => other,
        };
        Ok(Self {
            supplied,
            read_only,
            target,
            policy,
            backend: None,
        })
    }

    pub fn build(
        &mut self,
        through_pipeline: impl FnOnce(&ShaderPipeline) -> Result<Arc<CompiledShader>, Error>,
        offline: impl FnOnce(&MetalToolchain) -> Result<CompiledShader, Error>,
    ) -> Result<(OfflineAction, CompiledShader), Error> {
        if !self.read_only && self.target != Some(native::native_target()?) {
            // A Rust caller can select a one-off SDK without changing process
            // settings. Do not populate a different pipeline's namespace.
            if self.supplied.is_some()
                || self.policy != CompilerPolicy::Native
                || BackendKind::from_env() == Some(BackendKind::Helper)
            {
                return Err(invalid("pipeline target differs from PORT_SHADER_TARGET"));
            }
            let tools = MetalToolchain::discover(self.target.expect("build target"))?;
            return Ok((OfflineAction::Compile, offline(&tools)?));
        }
        let opened;
        let pipe = if let Some(p) = self.supplied {
            p
        } else {
            let config = CacheConfig::from_env();
            opened = if self.read_only {
                ShaderPipeline::native_stage_reader(config, self.policy)?
            } else {
                let kind = BackendKind::from_env().unwrap_or(BackendKind::InProcess);
                ShaderPipeline::with_policy(config, kind, self.policy)?
            };
            &opened
        };
        self.policy = pipe.policy();
        self.backend = Some(pipe.backend());
        let compile = || through_pipeline(pipe);
        let lib = if self.read_only {
            cache::run_cache_only(compile)?
        } else {
            compile()?
        };
        Ok((
            pipeline_action(pipe, self.supplied.is_some(), self.read_only),
            (*lib).clone(),
        ))
    }
}
