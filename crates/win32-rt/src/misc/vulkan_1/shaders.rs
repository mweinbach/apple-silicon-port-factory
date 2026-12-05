//! Opt-in live Vulkan compilation. Keep original modules for identifiers,
//! other APIs and compatibility. Only the synchronous pipeline call sees
//! shadow modules. Never split/retry a driver batch or replace public handles.

use super::{
    live_instances, PfnVkCreateShaderModule, PfnVkDestroyShaderModule, VkShaderModuleCreateInfo,
    VulkanBackend, VK_INCOMPLETE, VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, VK_SUCCESS,
};
use dxil_metal::hash::hash128;
use dxil_metal::vulkan_shader::{
    compile_moltenvk_msl, optimize_spirv, Failure, MoltenVkLayout, ProgramRequest,
};
use dxil_metal::{BackendKind, ShaderStage};
use std::ffi::{c_void, CStr, CString};
use std::ptr;
use std::sync::{Arc, OnceLock};

mod abi;
mod direct;
mod driver;
mod portable;
mod render;
mod state;
use abi::*;
pub(super) use driver::{driver_abi, instance_abi};
pub(super) use state::{created, destroyed, device_created, forget_device, Object};
use state::{COMPUTE, FRAGMENT};

pub(super) type CreatePipelines =
    unsafe extern "C" fn(usize, u64, u32, *const c_void, *const c_void, *mut u64) -> i32;
pub(super) const VK_ERROR_UNKNOWN: i32 = -13;

fn unsupported(message: impl Into<String>) -> Failure {
    Failure::Unsupported(message.into())
}

fn invalid(message: impl Into<String>) -> Failure {
    Failure::Invalid(message.into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Spirv,
    MixedMsl,
    DirectMsl,
    Capture,
    CacheOnly,
}

impl Target {
    fn whole(self) -> bool {
        matches!(self, Self::DirectMsl | Self::Capture | Self::CacheOnly)
    }
}

struct Mode {
    target: Result<Option<Target>, Failure>,
    required: bool,
}

impl Mode {
    fn parse(value: &str, cache_only: bool) -> Self {
        let (target, required) = match value {
            "" | "off" | "passthrough" => {
                return Self {
                    target: Ok(None),
                    required: false,
                }
            }
            "spirv" => (Target::Spirv, false),
            "spirv-required" => (Target::Spirv, true),
            "mixed-msl" => (Target::MixedMsl, false),
            "mixed-msl-required" => (Target::MixedMsl, true),
            "direct-msl" => (Target::DirectMsl, false),
            "direct-msl-required" => (Target::DirectMsl, true),
            "capture" => (Target::Capture, true),
            "cache-only" => (Target::CacheOnly, true),
            _ => {
                return Self {
                    target: Err(invalid(format!("PORT_VULKAN_SHADER_MODE={value:?}"))),
                    required: true,
                }
            }
        };
        Self {
            target: if cache_only && target != Target::CacheOnly {
                Err(unsupported(
                    "live Vulkan processing disabled in cache-only, sealed or iOS builds",
                ))
            } else {
                Ok(Some(target))
            },
            required,
        }
    }

    fn tracks(&self, kind: Object) -> bool {
        matches!(
            (&self.target, kind),
            (
                Ok(Some(
                    Target::MixedMsl | Target::DirectMsl | Target::Capture | Target::CacheOnly
                )),
                _
            ) | (Ok(Some(Target::Spirv)), Object::Module)
        )
    }

    fn live_target(&self) -> Result<Option<Target>, Failure> {
        // Check each call. Sealing or automatic cache-only selection can happen
        // after the first module. A thread-local verification scope must not
        // permanently change tracking for other calls or other threads.
        let target = self.target.clone()?;
        if target.is_some_and(|t| t != Target::CacheOnly)
            && dxil_metal::cache::source_compilation_disabled()
        {
            return Err(unsupported(
                "live Vulkan processing disabled in cache-only, archive-only or sealed execution",
            ));
        }
        Ok(target)
    }
}

fn mode() -> &'static Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    MODE.get_or_init(|| {
        if dxil_metal::vulkan_bundle::active().is_some() {
            return Mode::parse("cache-only", true);
        }
        let value = std::env::var_os("PORT_VULKAN_SHADER_MODE").unwrap_or_default();
        let value = value.to_string_lossy();
        let cache_only = !matches!(&*value, "" | "off" | "passthrough")
            && (cfg!(target_os = "ios")
                || dxil_metal::precompiled::active().is_some()
                || matches!(BackendKind::from_env(), Some(BackendKind::CacheOnly)));
        Mode::parse(&value, cache_only)
    })
}

#[cfg(target_os = "macos")]
pub(super) fn verify_packaged_playback() -> Result<(), Failure> {
    // Also catches early initialization of a different mode before activation.
    if !mode().required || mode().live_target()? != Some(Target::CacheOnly) {
        return Err(invalid("Vulkan package requires cache-only playback"));
    }
    portable::check_target(portable::player()?)
}

pub(super) fn replay() -> bool {
    mode().target == Ok(Some(Target::CacheOnly))
}

// Do not hand out an unwrapped alternate compiler or a private resolver.
// These are outside the tracked Vulkan pipeline path even on a newer ICD.
pub(super) fn hidden_proc(name: &str) -> bool {
    (name.starts_with("vk_icd")
        || matches!(
            name,
            "vkCreateShadersEXT"
                | "vkCreateRayTracingPipelinesKHR"
                | "vkCreateRayTracingPipelinesNV"
                | "vkCreateExecutionGraphPipelinesAMDX"
                | "vkCreateDataGraphPipelinesARM"
                | "vkCreatePipelineBinariesKHR"
                | "vkGetShaderModuleCreateInfoIdentifierEXT"
                | "vkSetMoltenVKConfigurationMVK"
                | "portSetShaderMetadataMVK1"
        ))
        && replay()
}

pub(super) unsafe fn replay_module(info: &VkShaderModuleCreateInfo) -> Result<Vec<u32>, Failure> {
    let code = words(info)?;
    if code.len() < 5 || code[0] != 0x0723_0203 {
        return Err(unsupported("cache-only requires original SPIR-V"));
    }
    Ok(code)
}

// MoltenVK 1.4 deserializes and compiles cached MSL in the constructor.
pub(super) unsafe fn empty_cache(ptr: *const c_void) -> bool {
    read(ptr.cast::<CacheInfo>(), "pipeline cache")
        .is_ok_and(|c| c.header.ty == 17 && c.header.next.is_null() && c.initial_size == 0)
}

unsafe fn read<T: Copy>(ptr: *const T, what: &str) -> Result<T, Failure> {
    if ptr.is_null() {
        return Err(invalid(format!("null {what}")));
    }
    Ok(ptr.read_unaligned())
}

unsafe fn words(info: &VkShaderModuleCreateInfo) -> Result<Vec<u32>, Failure> {
    if info.s_type != VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO
        || !info.p_next.is_null()
        || info.flags != 0
    {
        return Err(unsupported("shader module flags or chain"));
    }
    if info.p_code.is_null() || info.code_size == 0 || !info.code_size.is_multiple_of(4) {
        return Err(invalid("shader module code pointer or size"));
    }
    if info.code_size > 64 * 1024 * 1024 {
        return Err(unsupported("shader module exceeds 64 MiB processing limit"));
    }
    Ok((0..info.code_size / 4)
        .map(|i| info.p_code.add(i).read_unaligned())
        .collect())
}

unsafe fn specialization(ptr: *const Specialization) -> Result<Vec<(u32, u32)>, Failure> {
    if ptr.is_null() {
        return Ok(Vec::new());
    }
    let info = ptr.read_unaligned();
    let mut values = Vec::new();
    for i in 0..info.count as usize {
        let e = read(info.entries.wrapping_add(i), "specialization entry")?;
        if e.size != 4 {
            return Err(unsupported(format!("SpecId {} has width {}", e.id, e.size)));
        }
        if info.data.is_null()
            || e.offset as usize + 4 > info.size
            || values.iter().any(|&(id, _)| id == e.id)
        {
            return Err(invalid("specialization range or duplicate constantID"));
        }
        values.push((
            e.id,
            info.data
                .add(e.offset as usize)
                .cast::<u32>()
                .read_unaligned(),
        ));
    }
    Ok(values)
}

fn digest(words: &[u32]) -> u128 {
    // Native Vulkan words are little endian on all supported hosts.
    hash128(unsafe {
        std::slice::from_raw_parts(words.as_ptr().cast(), std::mem::size_of_val(words))
    })
}

struct Module {
    device: usize,
    handle: u64,
    destroy: PfnVkDestroyShaderModule,
}

impl Drop for Module {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.device, self.handle, ptr::null()) };
    }
}

struct Inline {
    info: VkShaderModuleCreateInfo,
    _words: Vec<u32>,
}

// All pointers installed in the copied create infos refer to the caller's
// original storage or stable heap allocations held until the driver returns.
#[derive(Default)]
struct Prepared {
    modules: Vec<Module>,
    names: Vec<CString>,
    stages: Vec<Stage>,
    // Each pNext points into its own allocation, even when this Vec grows.
    #[allow(clippy::vec_box)]
    inline: Vec<Box<Inline>>,
    reports: Vec<String>,
    store: Option<(ProgramRequest, bool)>,
    driver_error: Option<i32>,
}

struct Context<'a> {
    vk: &'a VulkanBackend,
    device: usize,
    create: PfnVkCreateShaderModule,
    destroy: PfnVkDestroyShaderModule,
    pipelines: CreatePipelines,
    target: Target,
}

impl Context<'_> {
    unsafe fn msl_driver(&self, has_sets: bool) -> Result<driver::SetWorkgroup, Failure> {
        let (_, set_size) = driver::direct(
            self.vk,
            self.create as *const c_void,
            self.pipelines as *const c_void,
            has_sets,
            false,
        )?;
        if has_sets {
            state::check_descriptor_access(self.device)?;
        }
        Ok(set_size)
    }

    unsafe fn temporary(
        &self,
        p: &mut Prepared,
        info: &VkShaderModuleCreateInfo,
        backend: &str,
    ) -> Result<u64, Failure> {
        let mut handle = 0;
        let status = (self.create)(self.device, info, ptr::null(), &mut handle);
        if status != VK_SUCCESS || handle == 0 {
            p.driver_error = Some(if status == VK_SUCCESS {
                VK_ERROR_UNKNOWN
            } else {
                status
            });
            return Err(Failure::Compiler(format!(
                "driver rejected {backend} module, VkResult={status}"
            )));
        }
        p.modules.push(Module {
            device: self.device,
            handle,
            destroy: self.destroy,
        });
        Ok(handle)
    }

    unsafe fn stage(
        &self,
        prepared: &mut Prepared,
        stage: &mut Stage,
        layout: u64,
        native: Option<(&MoltenVkLayout, driver::SetWorkgroup)>,
    ) -> Result<(), Failure> {
        if stage.header.ty != 18 || stage.name.is_null() {
            return Err(invalid("pipeline shader stage or entry name"));
        }
        let kind = match stage.stage {
            1 => ShaderStage::Vertex,
            FRAGMENT => ShaderStage::Fragment,
            COMPUTE => ShaderStage::Compute,
            _ => return Err(unsupported(format!("stage flags {:#x}", stage.stage))),
        };
        let inline = stage.module == 0;
        let original = if inline {
            // Support the maintenance5 inline form only when it is the sole
            // chain element. Keep the form, flags and chain intact for the ICD.
            if native.is_some()
                || stage.header.next.is_null()
                || stage.header.next.read_unaligned().ty
                    != VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO
            {
                return Err(unsupported(
                    "inline, identifier or missing module for requested mode",
                ));
            }
            Arc::new(words(
                &stage
                    .header
                    .next
                    .cast::<VkShaderModuleCreateInfo>()
                    .read_unaligned(),
            )?)
        } else {
            if !stage.header.next.is_null() {
                return Err(unsupported("shader stage pNext"));
            }
            state::module(self.device, stage.module)?
        };
        let name = CStr::from_ptr(stage.name)
            .to_str()
            .map_err(|_| invalid("non-UTF-8 entry"))?;
        let input = digest(&original);
        let original_handle = stage.module;
        let identify = |reason: Failure| {
            let context = format!("stage={kind:?} entry={name:?} layout={layout:#x} module={original_handle:#x} input={input:032x}");
            match reason {
                Failure::Invalid(e) => Failure::Invalid(format!("{context} {e}")),
                Failure::Unsupported(e) => Failure::Unsupported(format!("{context} {e}")),
                Failure::Compiler(e) => Failure::Compiler(format!("{context} {e}")),
            }
        };
        let mut details = String::new();
        let (code, rewrites, backend, group) = if let Some((plan, set_size)) = native {
            if stage.flags != 0 {
                return Err(unsupported("direct MSL stage flags"));
            }
            let spec = specialization(stage.specialization).map_err(identify)?;
            let result =
                compile_moltenvk_msl(&original, kind, name, plan, &spec).map_err(identify)?;
            details = format!(
                " metal_entry={:?} workgroup={:?} removed_nops={} removed_dead={} ir={:?}",
                result.metal_entry,
                result.workgroup,
                result.removed_nops,
                result.removed_dead_instructions,
                result.optimization
            );
            let metal_name = CString::new(result.metal_entry)
                .map_err(|_| invalid("Metal entry contains NUL"))?;
            stage.name = metal_name.as_ptr();
            prepared.names.push(metal_name);
            // The original specialization info remains attached. All values
            // were baked above, so the MSL has no function constants to set.
            (
                result.words,
                result.rewrites,
                "msl",
                result.workgroup.map(|dims| (set_size, dims)),
            )
        } else {
            let result = optimize_spirv(&original, kind, name).map_err(identify)?;
            (result.words, result.rewrites, "spirv", None)
        };

        let output = digest(&code);
        if native.is_some() || rewrites != 0 {
            let info = VkShaderModuleCreateInfo {
                s_type: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
                p_next: ptr::null(),
                flags: 0,
                code_size: std::mem::size_of_val(code.as_slice()),
                p_code: code.as_ptr(),
            };
            if inline {
                let storage = Box::new(Inline { info, _words: code });
                stage.header.next = ptr::from_ref(&storage.info).cast();
                prepared.inline.push(storage);
            } else {
                let handle = self.temporary(prepared, &info, backend)?;
                if let Some((set_size, [x, y, z])) = group {
                    set_size(handle, x, y, z);
                }
                stage.module = handle;
            }
        }
        prepared.reports.push(format!(
            "stage={kind:?} backend={backend} rewrites={rewrites} entry={name:?} layout={layout:#x} module={original_handle:#x} input={input:032x} output={output:032x}{details}"
        ));
        Ok(())
    }

    unsafe fn compute(&self, p: &mut Prepared, ci: &mut Compute) -> Result<(), Failure> {
        check_pipeline(ci.header, ci.flags, false)?;
        if ci.stage.stage != COMPUTE {
            return Err(invalid("expected compute stage"));
        }
        if self.target.whole() {
            self.program(p, ci.layout, std::slice::from_mut(&mut ci.stage), None)
        } else if self.target == Target::MixedMsl {
            let layout = state::layout(self.device, ci.layout)?;
            let [compute, _] = layout.mixed()?;
            self.stage(
                p,
                &mut ci.stage,
                ci.layout,
                Some((&compute, self.msl_driver(!layout.sets.is_empty())?)),
            )
        } else {
            self.stage(p, &mut ci.stage, ci.layout, None)
        }
    }

    unsafe fn graphics(&self, p: &mut Prepared, ci: &mut Graphics) -> Result<(), Failure> {
        let rendering = check_pipeline(ci.header, ci.flags, true)?;
        if !(1..=2).contains(&ci.count) || ci.stages.is_null() {
            return Err(unsupported("expected vertex or vertex/fragment stages"));
        }
        // With fixed discard, fragment state (including its pointers) may be
        // ignored. Do not inspect that state even on the SPIR-V route.
        if !self.target.whole()
            && ci.count == 2
            && read(ci.raster, "rasterization state")?.discard != 0
        {
            return Err(unsupported("rasterizer discard with fragment stage"));
        }
        if self.target.whole() {
            let mut stages = (0..ci.count as usize)
                .map(|i| ci.stages.add(i).read_unaligned())
                .collect::<Vec<_>>();
            // A mesh pipeline can ignore vertex input and assembly pointers.
            if !matches!(
                stages.as_slice(),
                [Stage { stage: 1, .. }]
                    | [
                        Stage { stage: 1, .. },
                        Stage {
                            stage: FRAGMENT,
                            ..
                        }
                    ]
                    | [
                        Stage {
                            stage: FRAGMENT,
                            ..
                        },
                        Stage { stage: 1, .. }
                    ]
            ) {
                return Err(unsupported("graphics stage combination"));
            }
            let graphics = render::graphics(self.device, ci, rendering)?;
            self.program(p, ci.layout, &mut stages, Some(graphics))?;
            p.stages = stages;
            ci.stages = p.stages.as_ptr();
            return Ok(());
        }
        let native = if self.target == Target::MixedMsl {
            simple_graphics(self.device, ci, rendering)?;
            let layout = state::layout(self.device, ci.layout)?;
            let [_, fragment] = layout.mixed()?;
            let set_size = self.msl_driver(!layout.sets.is_empty())?;
            Some((fragment, set_size))
        } else {
            None
        };
        let mut seen = 0;
        for i in 0..ci.count as usize {
            let mut stage = ci.stages.add(i).read_unaligned();
            if !matches!(stage.stage, 1 | FRAGMENT)
                || seen & stage.stage != 0
                || (ci.count == 1 && stage.stage != 1)
            {
                return Err(unsupported("graphics stage combination"));
            }
            seen |= stage.stage;
            // The reviewed drivers reflect vertex outputs from SPIR-V.
            let msl = if stage.stage == FRAGMENT {
                native
                    .as_ref()
                    .map(|(fragment, set_size)| (fragment, *set_size))
            } else {
                None
            };
            self.stage(p, &mut stage, ci.layout, msl)?;
            p.stages.push(stage);
        }
        if seen & 1 == 0 || (native.is_some() && seen != 1 | FRAGMENT) {
            return Err(unsupported("mixed MSL requires a vertex/fragment pair"));
        }
        ci.stages = p.stages.as_ptr();
        Ok(())
    }
}

// Reject unknown chains *before* looking at potentially ignored fields (e.g.
// graphics pipeline libraries and binaries). Keep all accepted chains verbatim.
unsafe fn check_pipeline(
    header: Header,
    flags: u32,
    graphics: bool,
) -> Result<*const Rendering, Failure> {
    // Allow derivative batches and early return. In particular never undermine
    // DISABLE_OPTIMIZATION, FAIL_ON_PIPELINE_COMPILE_REQUIRED or DISPATCH_BASE.
    if header.ty != (if graphics { 28 } else { 29 }) || flags & !(2 | 4 | 0x200) != 0 {
        return Err(unsupported(format!(
            "pipeline type={} flags={flags:#x}",
            header.ty
        )));
    }
    let mut next = header.next;
    let mut rendering: *const Rendering = ptr::null();
    for _ in 0..2 {
        if next.is_null() {
            break;
        }
        let item = next.read_unaligned();
        match item.ty {
            1_000_192_000 => {} // VkPipelineCreationFeedbackCreateInfo
            1_000_044_002 if graphics && rendering.is_null() => rendering = next.cast(),
            ty => return Err(unsupported(format!("pipeline pNext sType={ty}"))),
        }
        next = item.next;
    }
    if !next.is_null() {
        return Err(unsupported("pipeline extension chain"));
    }
    Ok(rendering)
}

unsafe fn simple_graphics(
    device: usize,
    ci: &Graphics,
    rendering: *const Rendering,
) -> Result<(), Failure> {
    if ci.count != 2 {
        return Err(unsupported("mixed MSL requires a vertex/fragment pair"));
    }
    if ci.render_pass != 0 {
        if ci.subpass != 0 {
            return Err(unsupported("nonzero subpass"));
        }
        state::render_pass(device, ci.render_pass)?.simple()?;
    } else {
        let r = read(rendering, "dynamic rendering")?;
        if r.view_mask != 0
            || r.count != 1
            || r.depth != 0
            || r.stencil != 0
            || !state::color_format(read(r.formats, "dynamic color format")?)
        {
            return Err(unsupported("direct fragment dynamic rendering attachments"));
        }
    }
    render::ordinary_dynamic(ci, false)?;
    let r = read(ci.raster, "rasterization state")?;
    if r.discard != 0 || !r.header.next.is_null() {
        return Err(unsupported("rasterizer discard or chain"));
    }
    let s = read(ci.samples, "multisample state")?;
    if !s.header.next.is_null()
        || s.count != 1
        || s.sample_shading != 0
        || s.alpha_to_coverage != 0
        || s.alpha_to_one != 0
        || (!s.mask.is_null() && s.mask.read_unaligned() != u32::MAX)
    {
        return Err(unsupported(
            "MSL fragment needs ordinary single-sample coverage",
        ));
    }
    Ok(())
}

pub(super) struct Call<'a> {
    pub f: CreatePipelines,
    pub device: usize,
    pub cache: u64,
    pub allocator: *const c_void,
    pub out: &'a mut [u64],
}

impl Call<'_> {
    unsafe fn forward(&mut self, infos: *const c_void) -> i32 {
        let out = if self.out.is_empty() {
            ptr::null_mut()
        } else {
            self.out.as_mut_ptr()
        };
        (self.f)(
            self.device,
            self.cache,
            self.out.len() as u32,
            infos,
            self.allocator,
            out,
        )
    }

    pub(super) unsafe fn run(
        &mut self,
        vk: &VulkanBackend,
        graphics: bool,
        infos: *const c_void,
    ) -> i32 {
        let policy = mode();
        let target = match policy.live_target() {
            Ok(None) => return self.forward(infos),
            Ok(Some(target)) => target,
            Err(reason) => return self.decline(policy.required, infos, &reason),
        };
        let (Some(create), Some(destroy)) = (
            vk.device_proc_ptr(self.device, c"vkCreateShaderModule"),
            vk.device_proc_ptr(self.device, c"vkDestroyShaderModule"),
        ) else {
            return self.decline(
                policy.required,
                infos,
                &unsupported("driver module functions unavailable"),
            );
        };
        let ctx = Context {
            vk,
            device: self.device,
            target,
            pipelines: self.f,
            create: std::mem::transmute(create),
            destroy: std::mem::transmute(destroy),
        };
        if graphics {
            self.batch(infos.cast(), policy.required, |p, ci| ctx.graphics(p, ci))
        } else {
            self.batch(infos.cast(), policy.required, |p, ci| ctx.compute(p, ci))
        }
    }

    unsafe fn decline(&mut self, required: bool, infos: *const c_void, reason: &Failure) -> i32 {
        if required {
            self.out.fill(0);
            log::error!(target: "vulkan", "PORT_VK_SHADER rejected batch: {reason}");
            VK_ERROR_UNKNOWN
        } else {
            log::warn!(target: "vulkan", "PORT_VK_SHADER passthrough batch: {reason}");
            self.forward(infos)
        }
    }

    unsafe fn batch<T: Copy>(
        &mut self,
        infos: *const T,
        required: bool,
        prepare: impl Fn(&mut Prepared, &mut T) -> Result<(), Failure>,
    ) -> i32 {
        let mut scratch = Vec::with_capacity(self.out.len());
        let mut keep = Vec::with_capacity(self.out.len());
        for index in 0..self.out.len() {
            let original = infos.add(index).read_unaligned();
            let mut ci = original;
            let mut p = Prepared::default();
            if let Err(reason) = prepare(&mut p, &mut ci) {
                // Preparation has never created a public pipeline. A required
                // batch fails with all outputs null. Propagate actual driver
                // failures even in compatibility mode (OOM, device loss, ...).
                if required || p.driver_error.is_some() {
                    self.out.fill(0);
                    log::error!(target: "vulkan", "PORT_VK_SHADER rejected index={index}: {reason}");
                    return p.driver_error.unwrap_or(VK_ERROR_UNKNOWN);
                }
                log::warn!(target: "vulkan", "PORT_VK_SHADER passthrough index={index}: {reason}");
                ci = original;
                p = Prepared::default();
            }
            scratch.push(ci);
            keep.push(p);
        }
        // One call preserves basePipelineIndex, feedback chains, cache, early
        // return and partial success. No locks or guest pointer writes here.
        let status = self.forward(scratch.as_ptr().cast());
        for (index, p) in keep.iter().enumerate() {
            let handle = self.out[index];
            for report in &p.reports {
                log::info!(target: "vulkan",
                    "PORT_VK_SHADER submitted index={index} pipeline={handle:#x} batch_result={status} {report}");
            }
        }
        if status == VK_SUCCESS && self.out.iter().all(|&h| h != 0) {
            if let Some((_, replay)) = keep.first().and_then(|p| p.store.as_ref()) {
                let requests = keep
                    .iter()
                    .filter_map(|p| p.store.as_ref().map(|(r, _)| r))
                    .collect::<Vec<_>>();
                if requests.len() != keep.len() {
                    log::error!(target:"vulkan","PORT_VK_STORE incomplete batch bookkeeping");
                } else if let Err(e) = portable::linked(&requests, *replay) {
                    log::error!(target:"vulkan","PORT_VK_STORE failed to record linked batch: {e}");
                }
            }
        }
        status
    }
}

#[cfg(test)]
mod tests;
