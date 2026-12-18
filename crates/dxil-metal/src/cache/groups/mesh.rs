//! Mesh stages share one payload and raster ABI. Keep the producer decision
//! lazy so a cache-only player never has to import LLVM or probe build tools.
use super::{mesh_group_key, stage};
use crate::{
    native_dxil::{self, mesh::check_link},
    selection::Route,
    CompileRequest, CompiledShader, CompilerPolicy, Error, ShaderPipeline, ShaderProducer,
    ShaderStage,
};
use std::{cell::LazyCell, sync::Arc};

/// All the libraries for one mesh pipeline, in execution order.
#[derive(Debug, Clone)]
pub struct MeshStages {
    pub amplification: Option<Arc<CompiledShader>>,
    pub mesh: Arc<CompiledShader>,
    pub pixel: Option<Arc<CompiledShader>>,
}

impl ShaderPipeline {
    /// Resolve a mesh recipe as one unit. Supply the base portable recipe key
    /// (the lazy indirect variant reuses its libraries) and the renderer's
    /// side-effect-free check of native pipeline state. Only a capability
    /// decline in exploratory mixed mode permits rebuilding the group on MSC.
    pub fn compile_mesh(
        &self,
        recipe_key: u128,
        amplification: Option<&CompileRequest<'_>>,
        mesh: &CompileRequest<'_>,
        pixel: Option<&CompileRequest<'_>>,
        preflight: impl FnOnce() -> Result<(), Error>,
    ) -> Result<MeshStages, Error> {
        let a = amplification
            .map(|r| stage(r, ShaderStage::Amplification))
            .transpose()?;
        let m = stage(mesh, ShaderStage::Mesh)?;
        let p = pixel.map(|r| stage(r, ShaderStage::Fragment)).transpose()?;
        let requests = [a.as_ref(), Some(&m), p.as_ref()];
        for req in requests.into_iter().flatten() {
            if req.root_signature.map(|r| r.hash()) != m.root_signature.map(|r| r.hash()) {
                return Err(Error::InvalidInput(
                    "mesh stages require the same global root signature".into(),
                ));
            }
            // The legacy key encodes an absent name as an empty string. Do
            // not let an explicitly empty native name hit or poison that key.
            if self.policy != CompilerPolicy::Msc
                && req.options.metal_function_name.as_deref() == Some("")
            {
                return Err(Error::InvalidInput(
                    "empty mesh group Metal entry name".into(),
                ));
            }
        }
        let link = LazyCell::new(|| {
            check_link(
                a.as_ref().map(|r| r.dxil),
                m.dxil,
                p.as_ref().map(|r| r.dxil),
            )
        });
        let state = LazyCell::new(preflight);
        let group = (self.policy == CompilerPolicy::PreferNative)
            .then(|| mesh_group_key(recipe_key, &self.fingerprint, a.as_ref(), &m, p.as_ref()));
        let route = LazyCell::new(|| {
            let approved = self.approved(recipe_key);
            if approved == Some(false) {
                return Ok(Route::Reference);
            }
            // Inspect every member before compiling the first. An unsupported
            // partner must not hide malformed input or a bad renderer request.
            let stages = requests
                .into_iter()
                .flatten()
                .map(|r| self.check_native(r));
            let abi = link.as_ref().map(|_| ()).map_err(Clone::clone);
            super::choose_group(
                recipe_key,
                approved,
                [abi, (*state).clone()].into_iter().chain(stages),
            )
        });
        if self.policy == CompilerPolicy::Native {
            link.as_ref().map_err(Clone::clone)?;
            (*state).clone()?;
        }
        let build = |r: &CompileRequest<'_>| -> Result<_, Error> {
            let shader = self.compile_routed(r, group, || {
                if group.is_some() {
                    (*route).clone()
                } else {
                    Ok(Route::Default)
                }
            })?;
            if shader.producer.is_native() {
                super::ordered::reject_other_partner(&shader)?;
                let default_name = match shader.stage {
                    ShaderStage::Amplification => native_dxil::OBJECT_ENTRY,
                    ShaderStage::Mesh => native_dxil::MESH_ENTRY,
                    ShaderStage::Fragment => native_dxil::FRAGMENT_ENTRY,
                    _ => return Err(Error::Io("unexpected native mesh group stage".into())),
                };
                let requested = r
                    .options
                    .metal_function_name
                    .as_deref()
                    .unwrap_or(default_name);
                if Some(shader.stage) != r.expected_stage || shader.function_name != requested {
                    return Err(Error::Io(
                        "native mesh group export disagrees with request".into(),
                    ));
                }
            }
            Ok(shader)
        };
        let stages = MeshStages {
            amplification: a.as_ref().map(build).transpose()?,
            mesh: build(&m)?,
            pixel: p.as_ref().map(build).transpose()?,
        };
        let native = stages.mesh.producer.is_native();
        for shader in [&stages.amplification, &stages.pixel]
            .into_iter()
            .flatten()
            .chain(std::iter::once(&stages.mesh))
        {
            self.check_approval(recipe_key, shader)?;
            if shader.producer.is_native() != native
                || (native && shader.producer != ShaderProducer::NativeDxil)
            {
                return Err(Error::Io(format!(
                    "incompatible producers for mesh recipe {recipe_key:032x}"
                )));
            }
            if native
                && (!matches!(
                    &shader.native_bindings,
                    Some(crate::native::NativeBindings::Dxil(_))
                ) || shader.reflection.stage != shader.stage
                    || shader.reflection.function_name != shader.function_name
                    || !crate::native_dxil::allows_native_function_constants(&shader.reflection)
                    || !crate::native_dxil::allows_native_reflection_json(
                        shader.stage,
                        &shader.reflection.json,
                    ))
            {
                return Err(Error::Io(format!(
                    "incompatible native mesh reflection for {:?}",
                    shader.stage
                )));
            }
        }
        if native {
            let (a, m) = link.as_ref().map_err(Clone::clone)?;
            (*state).clone()?;
            if stages.amplification.as_ref().map(|s| &s.reflection.info) != a.as_ref()
                || &stages.mesh.reflection.info != m
                || stages.pixel.as_ref().is_some_and(|s| {
                    s.reflection.info.fragment_summary().is_none()
                })
            {
                return Err(Error::Io(
                    "cached mesh group reflection disagrees with its original stages".into(),
                ));
            }
        }
        Ok(stages)
    }
}
