//! An opt-in indirect mesh draw may select a narrower implementation of
//! the original fragment. Both render states use the same mesh, root,
//! raster and attachment configuration. The check runs before either grid.
//! Archive enumeration and pipeline creation share the same eligibility.
use super::{visibility, MeshDesc, MtlComputePso, MtlLibrary, MtlRenderPipeline};
use crate::metal::pipeline::function_descriptor;
use dxil_metal::{
    hash::KeyHasher, native_dxil::indexed::draw::prepared, pso_cache::PipelineCache,
    CompiledShader, ShaderProducer, StageInfo,
};
use objc2::rc::Retained;
use objc2_metal::{
    MTL4MeshRenderPipelineDescriptor, MTL4PipelineOptions, MTL4ShaderReflection, MTLBinding,
    MTLBindingType, MTLRenderPipelineState,
};

pub(super) struct Plan {
    names: prepared::Entries,
    pub check: u128,
    pub render: u128,
    pub ordinary: u128,
}

pub(crate) struct Pipelines {
    pub check: Retained<MtlComputePso>,
    pub render: Retained<MtlRenderPipeline>,
}

impl Plan {
    pub fn for_draw(
        d: &MeshDesc,
        mesh: &CompiledShader,
        pixel: Option<&CompiledShader>,
        primary: u128,
    ) -> Result<Option<Self>, String> {
        let Some(ps) = pixel else { return Ok(None) };
        if !cfg!(feature = "experimental-prepared-gradients")
            || d.amplification.is_some()
            || d.sample_count != 1
            || d.sample_mask & 1 == 0
            || mesh.producer != ShaderProducer::NativeDxil
            || !matches!(
                &mesh.reflection.info,
                StageInfo::Mesh {
                    primitive_topology: 2,
                    ..
                }
            )
            || ps.reflection.needs_function_constants
            || !ps.reflection.function_constants.is_empty()
            || [mesh, ps].iter().any(|s| {
                dxil_metal::air_tbuf::shader_tbuf_fc_flags(&s.reflection) != (false, false)
            })
            || !visibility::read_only(mesh)
        {
            return Ok(None);
        }
        let Some(names) = prepared::companion(ps).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let ordinary = reflected_key(primary);
        let (check, render) = keys(&names, ps.key, ordinary);
        Ok(Some(Self {
            names,
            check,
            render,
            ordinary,
        }))
    }

    pub fn build(
        self,
        cache: &PipelineCache,
        library: &MtlLibrary,
        desc: &MTL4MeshRenderPipelineDescriptor,
    ) -> Result<Pipelines, String> {
        let check = cache
            .compute_pipeline_from_function(Some(self.check), library, &self.names.check)
            .map_err(|e| format!("fragment filter check {:032x}: {e}", self.check))?;
        request_bindings(desc);
        let fragment = function_descriptor(library, &self.names.fragment);
        desc.setFragmentFunctionDescriptor(Some(&fragment));
        let render = cache
            .render_pipeline(Some(self.render), desc)
            .map_err(|e| format!("prepared mesh fragment {:032x}: {e}", self.render))?;
        Ok(Pipelines { check, render })
    }
}

// Changing a grid address alone can fail to invalidate the mesh stage's
// indirect arguments on Apple9. Reasserting a live mesh root fixes this,
// but a fragment-only table does not. Require the final Metal bindings of
// both render states. No reflection means no single-pass selection.
pub(super) fn request_bindings(desc: &MTL4MeshRenderPipelineDescriptor) {
    let options = desc.options().unwrap_or_else(MTL4PipelineOptions::new);
    options.setShaderReflection(options.shaderReflection() | MTL4ShaderReflection::BindingInfo);
    desc.setOptions(Some(&options));
}

pub(super) fn uses_root(pso: &MtlRenderPipeline) -> bool {
    let Some(info) = pso.reflection() else {
        return false;
    };
    let bindings = info.meshBindings();
    (0..bindings.count()).any(|i| {
        let binding = bindings.objectAtIndex(i);
        binding.r#type() == MTLBindingType::Buffer
            && binding.index() == dxil_metal::runtime::ARGUMENT_BUFFER_BIND_POINT as usize
            && binding.isUsed()
    })
}

fn reflected_key(primary: u128) -> u128 {
    let mut key = KeyHasher::new("d3d12-metal mesh filter pair bindings v1");
    key.u128(primary);
    key.finish()
}

fn keys(names: &prepared::Entries, pixel: u128, primary: u128) -> (u128, u128) {
    let mut check = KeyHasher::new("d3d12-metal fragment filters compute v1");
    check.u128(pixel).bytes(names.check.as_bytes());
    let mut render = KeyHasher::new("d3d12-metal fragment filters render v1");
    render
        .u128(primary)
        .u128(pixel)
        .bytes(names.fragment.as_bytes());
    (check.finish(), render.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_selector_may_share_across_render_recipes() {
        let mut names = prepared::Entries {
            check: "check".into(),
            fragment: "short".into(),
        };
        let (selector, fragment) = keys(&names, 5, 7);
        assert_ne!(selector, fragment);
        assert_ne!(fragment, 7);
        assert_ne!(reflected_key(7), 7);
        assert_ne!(reflected_key(7), reflected_key(8));
        assert_eq!(keys(&names, 5, 8).0, selector);
        assert_ne!(keys(&names, 5, 8).1, fragment);
        assert_ne!(keys(&names, 6, 7).0, selector);
        assert_ne!(keys(&names, 6, 7).1, fragment);
        names.check.push('2');
        assert_ne!(keys(&names, 5, 7).0, selector);
        names.fragment.push('2');
        assert_ne!(keys(&names, 5, 7).1, fragment);
    }
}
