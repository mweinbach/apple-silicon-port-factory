//! Native Vulkan SPIR-V lookup and compilation on the shared [`ShaderPipeline`].
//! Mirrors [`super::opengl`]: hashes raw SPIR-V + entry + specialization + flags
//! before inspecting any source or tool, and honors `source_compilation_disabled()`
//! for strict cache-only playback on sealed macOS and iOS bundles.
use super::*;
use crate::spirv_metal::vulkan as vk;

impl ShaderPipeline {
    /// Returns the shared native/Naga pipeline used by `vulkan-metal`.
    pub fn vulkan_global() -> Result<&'static Self, Error> {
        Self::opengl_global()
    }

    pub fn compile_vulkan(
        &self,
        spirv: &[u8],
        stage: ShaderStage,
        opts: &vk::StageOptions,
    ) -> Result<Arc<CompiledShader>, Error> {
        opts.validate()?;
        let ns = self.converter_fingerprint();
        let key = vk::stage_key(ns, spirv, stage, opts);
        let read_only = source_compilation_disabled() || self.backend() == BackendKind::CacheOnly;
        let shader = if read_only {
            self.cache
                .lookup_exact(key, self.backend() == BackendKind::CacheOnly)
                .map_err(|e| {
                    Error::Io(format!(
                        "Vulkan {stage:?} ({}) cache-only lookup {key:032x} in {ns} failed. \
                         Recapture the original stage and rebuild the cache. {e}",
                        opts.entry
                    ))
                })?
        } else {
            if self.policy() == CompilerPolicy::Msc {
                return Err(Error::Unsupported(
                    "Native Vulkan compilation requires PORT_SHADER_COMPILER=native or prefer-native"
                        .into(),
                ));
            }
            self.cache.get_or_compile(key, || match &self.backend {
                Backend::InProcess(c) => {
                    vk::compile_in_namespace(ns, spirv, stage, opts, c.native_tools()?)
                }
                Backend::Helper(c) => c.compile_vulkan(spirv, stage, opts, key),
                Backend::CacheOnly => unreachable!(),
            })?
        };
        let m = vk::validate_artifact(&shader)?;
        if shader.stage != stage
            || shader.key != key
            || m.original_hash != hash128(spirv)
            || m.entry != opts.entry
            || m.flags != opts.flags()
            || m.specialization != opts.specialization
        {
            return Err(Error::Io(format!(
                "incompatible Vulkan stage artifact for {key:032x}"
            )));
        }
        if read_only && std::env::var_os("PORT_SHADER_TARGET").is_some() {
            let requested = crate::native::native_target()?;
            let build = m
                .build
                .as_ref()
                .expect("validate_artifact checked the build");
            let recorded = crate::native::parse_target(&build.target)?;
            if recorded != requested {
                return Err(Error::Io(format!(
                    "Vulkan deployment {recorded:?} differs from requested {requested:?}"
                )));
            }
        }
        if !read_only {
            if let Some(writer) = self.manifest() {
                if let Err(e) = writer.record_vulkan(spirv, stage, opts) {
                    log::warn!(target: "shaders", "Vulkan shader manifest: {e}");
                }
            }
        }
        Ok(shader)
    }

    pub fn compile_vulkan_program(
        &self,
        kind: vk::VulkanProgramKind,
        request_hash: u128,
        stages: &[vk::ProgramStageInput<'_>],
        ray_groups: Option<&crate::vulkan_shader::program::ray::Groups>,
    ) -> Result<Arc<CompiledShader>, Error> {
        self.compile_vulkan_program_inner(kind, request_hash, stages, ray_groups, None)
    }

    pub(crate) fn compile_vulkan_ray_program(
        &self,
        request_hash: u128,
        stages: &[vk::ProgramStageInput<'_>],
        ray_groups: &crate::vulkan_shader::program::ray::Groups,
        max_depth: u32,
    ) -> Result<Arc<CompiledShader>, Error> {
        self.compile_vulkan_program_inner(
            vk::VulkanProgramKind::RayTracing,
            request_hash,
            stages,
            Some(ray_groups),
            Some(max_depth),
        )
    }

    fn compile_vulkan_program_inner(
        &self,
        kind: vk::VulkanProgramKind,
        request_hash: u128,
        stages: &[vk::ProgramStageInput<'_>],
        ray_groups: Option<&crate::vulkan_shader::program::ray::Groups>,
        ray_max_depth: Option<u32>,
    ) -> Result<Arc<CompiledShader>, Error> {
        let ns = self.converter_fingerprint();
        let key = vk::program_key(ns, kind, request_hash);
        let read_only = source_compilation_disabled() || self.backend() == BackendKind::CacheOnly;
        let shader = if read_only {
            self.cache
                .lookup_exact(key, self.backend() == BackendKind::CacheOnly)
                .map_err(|e| {
                    Error::Io(format!(
                        "Vulkan program {} cache-only lookup {key:032x} in {ns} failed. {e}",
                        kind.as_str()
                    ))
                })?
        } else {
            if self.policy() == CompilerPolicy::Msc {
                return Err(Error::Unsupported(
                    "Native Vulkan compilation requires PORT_SHADER_COMPILER=native or prefer-native"
                        .into(),
                ));
            }
            self.cache.get_or_compile(key, || match &self.backend {
                Backend::InProcess(c) => vk::compile_program_in_namespace(
                    ns,
                    kind,
                    request_hash,
                    stages,
                    ray_groups,
                    ray_max_depth,
                    c.native_tools()?,
                ),
                Backend::Helper(c) => c.compile_vulkan_program(
                    kind,
                    request_hash,
                    stages,
                    ray_groups,
                    ray_max_depth,
                    key,
                ),
                Backend::CacheOnly => unreachable!(),
            })?
        };
        let m = vk::validate_program_artifact(&shader)?;
        if m.kind != kind || m.request_hash != request_hash {
            return Err(Error::Io(format!(
                "incompatible Vulkan program artifact for {key:032x}"
            )));
        }
        if read_only && std::env::var_os("PORT_SHADER_TARGET").is_some() {
            let requested = crate::native::native_target()?;
            let build = m
                .build
                .as_ref()
                .expect("validate_program_artifact checked the build");
            let recorded = crate::native::parse_target(&build.target)?;
            if recorded != requested {
                return Err(Error::Io(format!(
                    "Vulkan program deployment {recorded:?} differs from requested {requested:?}"
                )));
            }
        }
        Ok(shader)
    }
}
