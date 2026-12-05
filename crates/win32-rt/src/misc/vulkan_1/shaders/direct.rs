//! A whole guest stage group has one ABI and one portable identity. Keep
//! both the live compiler and the offline store behind the same admission,
//! temporary-module construction and single driver call.

use super::*;
use dxil_metal::vulkan_shader::{compile_program, GraphicsState, StageRequest};

unsafe fn snapshot(device: usize, stage: &Stage) -> Result<StageRequest, Failure> {
    if stage.header.ty != 18 || stage.name.is_null() || stage.flags != 0 {
        return Err(unsupported("direct stage flags, type or entry"));
    }
    let words = if stage.module == 0 {
        // The sole maintenance5 inline module is replaced with a private
        // handle. Never discard another pNext element or an identifier.
        if read(stage.header.next, "inline module")?.ty
            != VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO
        {
            return Err(unsupported("direct inline module chain"));
        }
        words(
            &stage
                .header
                .next
                .cast::<VkShaderModuleCreateInfo>()
                .read_unaligned(),
        )?
    } else {
        if !stage.header.next.is_null() {
            return Err(unsupported("direct stage pNext"));
        }
        (*state::module(device, stage.module)?).clone()
    };
    if words.first() != Some(&0x0723_0203) {
        return Err(unsupported("direct programs require original SPIR-V"));
    }
    let entry = CStr::from_ptr(stage.name)
        .to_str()
        .map_err(|_| invalid("non-UTF-8 entry"))?
        .to_owned();
    let mut specialization = specialization(stage.specialization)?;
    specialization.sort_unstable_by_key(|&(id, _)| id);
    Ok(StageRequest {
        stage: stage.stage,
        words,
        entry,
        specialization,
    })
}

impl Context<'_> {
    pub(super) unsafe fn program(
        &self,
        p: &mut Prepared,
        layout_handle: u64,
        stages: &mut [Stage],
        graphics: Option<GraphicsState>,
    ) -> Result<(), Failure> {
        let layout = state::layout(self.device, layout_handle)?;
        let has_sets = !layout.sets.is_empty();
        if has_sets {
            state::check_descriptor_access(self.device)?;
        }
        let (driver, set_size) = driver::direct(
            self.vk,
            self.create as *const c_void,
            self.pipelines as *const c_void,
            has_sets,
        )?;
        let request = ProgramRequest {
            driver,
            stages: stages
                .iter()
                .map(|s| snapshot(self.device, s))
                .collect::<Result<_, _>>()?,
            sets: layout.sets.clone(),
            pushes: layout.pushes.clone(),
            graphics,
        };
        let replay = self.target == Target::CacheOnly;
        let store = matches!(self.target, Target::Capture | Target::CacheOnly);
        let outputs = std::panic::catch_unwind(|| {
            if store {
                portable::prepare(&request, replay)
            } else {
                compile_program(&request)
            }
        })
        .map_err(|_| Failure::Compiler("direct program preparation panicked".into()))??;
        if outputs.len() != stages.len() {
            return Err(invalid("incomplete direct program"));
        }

        for (i, (stage, output)) in stages.iter_mut().zip(outputs).enumerate() {
            let input = &request.stages[i];
            let kind = match input.stage {
                1 => ShaderStage::Vertex,
                FRAGMENT => ShaderStage::Fragment,
                COMPUTE => ShaderStage::Compute,
                _ => return Err(unsupported("direct stage")),
            };
            // The reviewed mvk_private_api.h headers distinguish source
            // from data. A replay must never submit source, even on a hit.
            let backend = match (replay, output.words.first().copied()) {
                (true, Some(0x1998_1215)) => "metallib",
                (false, Some(0x1996_0412)) => "msl",
                _ => return Err(invalid("wrong direct module envelope for Vulkan mode")),
            };
            let info = VkShaderModuleCreateInfo {
                s_type: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
                p_next: ptr::null(),
                flags: 0,
                code_size: output.code_size()?,
                p_code: output.words.as_ptr(),
            };
            let name = CString::new(output.info.metal_entry.as_str())
                .map_err(|_| invalid("Metal entry contains NUL"))?;
            let handle = self.temporary(p, &info, backend)?;
            let status = driver::attach(self.vk, handle, &request, i, &output.info, &name)?;
            if status != VK_SUCCESS {
                p.driver_error = Some(status);
                return Err(Failure::Compiler(format!(
                    "driver rejected direct metadata, VkResult={status}"
                )));
            }
            if let Some([x, y, z]) = output.info.workgroup {
                set_size(handle, x, y, z);
            }
            p.reports.push(format!(
                "stage={kind:?} backend={backend} rewrites={} entry={:?} layout={layout_handle:#x} module={:#x} input={:032x} output={:032x} metal_entry={name:?} workgroup={:?} sizes={:?} metadata={} bytes={}",
                output.info.rewrites,input.entry,stage.module,digest(&input.words),digest(&output.words),
                output.info.workgroup,output.info.sizes_buffer,request.driver.metadata_version,info.code_size
            ));
            if request.driver.metadata_version == 0 {
                stage.name = name.as_ptr();
                p.names.push(name);
            }
            // Metadata V1 keeps the original name for SPIR-V reflection
            // and stores the MSL function name on the library. Specialization
            // is already baked and leaves no Metal function constants.
            stage.header.next = ptr::null();
            stage.module = handle;
        }
        if store {
            p.store = Some((request, replay));
        }
        Ok(())
    }
}
