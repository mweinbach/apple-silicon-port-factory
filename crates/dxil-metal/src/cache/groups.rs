//! Choose a producer for an entire pipeline. Two pipelines may share one
//! vertex program but need different compilers, depending on the linked pixel
//! program and input layout. Mixed entries therefore include the portable
//! recipe in the lookup key. Strict and historical namespaces retain stage
//! sharing. Prewarm, live creation and coverage must all call these methods.
use super::{Backend, ShaderPipeline};
use crate::hash::KeyHasher;
use crate::selection::Route;
use crate::{CompileRequest, CompiledShader, CompilerPolicy, Error, ShaderStage};
use std::{cell::LazyCell, sync::Arc};

mod linked;
pub use linked::{LinkedStages, StageVariants};
mod mesh;
mod ordered;
mod ray;
pub use ray::ray_dispatch_key;
pub use mesh::MeshStages;

type Pair = (Arc<CompiledShader>, Option<Arc<CompiledShader>>);

fn stage<'a>(req: &CompileRequest<'a>, stage: ShaderStage) -> Result<CompileRequest<'a>, Error> {
    if let Some(expected) = req.expected_stage {
        if expected != stage {
            return Err(Error::StageMismatch {
                expected,
                actual: stage,
            });
        }
    }
    Ok((*req).stage(stage))
}

/// Mixed lookup group for an ordinary vertex and optional pixel pair.
pub fn graphics_group_key(
    recipe: u128,
    fingerprint: &str,
    vs: &CompileRequest<'_>,
    ps: Option<&CompileRequest<'_>>,
) -> u128 {
    let mut group = KeyHasher::new("port-factory/linked-graphics/v1");
    group.u128(recipe).u128(vs.cache_key(fingerprint));
    if let Some(p) = ps {
        group.u128(p.cache_key(fingerprint));
    }
    group.finish()
}

/// Mixed lookup group for mesh stages. Use the base recipe for both ICB variants.
pub fn mesh_group_key(
    recipe: u128,
    fingerprint: &str,
    amplification: Option<&CompileRequest<'_>>,
    mesh: &CompileRequest<'_>,
    pixel: Option<&CompileRequest<'_>>,
) -> u128 {
    let mut key = KeyHasher::new("port-factory/linked-mesh/v1");
    key.u128(recipe);
    for req in [amplification, Some(mesh), pixel] {
        key.u32(u32::from(req.is_some()));
        if let Some(req) = req {
            key.u128(req.cache_key(fingerprint));
        }
    }
    key.finish()
}

/// The exact on-disk stage key inside any mixed lookup group.
pub fn group_stage_key(group: u128, request: u128) -> u128 {
    KeyHasher::new("port-factory/recipe-stage/v1")
        .u128(group)
        .u128(request)
        .finish()
}

// Evaluate all eligible members before committing to one ABI. A capability
// decline in one stage must never hide malformed input in a later stage.
fn choose_group(
    recipe: u128,
    approved: Option<bool>,
    checks: impl IntoIterator<Item = Result<(), Error>>,
) -> Result<Route, Error> {
    let mut decline = None;
    for check in checks {
        match check {
            Ok(()) => (),
            Err(Error::Unsupported(reason)) if approved.is_none() => {
                decline.get_or_insert(reason);
            }
            Err(e) => return Err(e),
        }
    }
    if let Some(reason) = decline {
        log::info!(target: "shaders", "linked recipe {recipe:032x} uses MSC: {reason}");
        Ok(Route::Reference)
    } else {
        Ok(Route::Native)
    }
}

impl ShaderPipeline {
    fn approved(&self, recipe: u128) -> Option<bool> {
        match &self.backend {
            Backend::InProcess(c) => c.selection.as_ref(),
            Backend::Helper(c) => c.selection.as_ref(),
            Backend::CacheOnly => None,
        }
        .map(|s| s.contains(recipe))
    }

    fn check_approval(&self, recipe: u128, shader: &CompiledShader) -> Result<(), Error> {
        if self
            .approved(recipe)
            .is_some_and(|want| want != shader.producer.is_native())
        {
            return Err(Error::Io(format!(
                "cached {} shader conflicts with the selection for recipe {recipe:032x}",
                shader.producer.as_str()
            )));
        }
        log::debug!(target: "shaders", "recipe {recipe:032x}, {:?} {:032x}, producer {}",
            shader.stage, shader.key, shader.producer.as_str());
        Ok(())
    }

    /// Use the exact portable compute recipe (including threadgroup and
    /// immutability options) as the unit of approval.
    pub fn compile_compute(
        &self,
        recipe_key: u128,
        req: &CompileRequest<'_>,
    ) -> Result<Arc<CompiledShader>, Error> {
        let req = stage(req, ShaderStage::Compute)?;
        if self.policy != CompilerPolicy::PreferNative {
            return self.compile(&req);
        }
        let shader = self.compile_routed(&req, Some(recipe_key), || {
            Ok(match self.approved(recipe_key) {
                Some(true) => Route::Native,
                Some(false) => Route::Reference,
                None => Route::Default,
            })
        })?;
        self.check_approval(recipe_key, &shader)?;
        Ok(shader)
    }

    /// Compile linked stages with one ABI. The caller supplies the canonical
    /// portable graphics recipe and a side-effect-free native layout/state
    /// check. Only an explicit capability decline in exploratory mixed mode
    /// permits using the reference producer. Build and link errors stay errors.
    pub fn compile_graphics(
        &self,
        recipe_key: u128,
        vs: &CompileRequest<'_>,
        ps: Option<&CompileRequest<'_>>,
        preflight: impl FnOnce() -> Result<(), Error>,
    ) -> Result<Pair, Error> {
        let vs = stage(vs, ShaderStage::Vertex)?;
        let ps = ps.map(|p| stage(p, ShaderStage::Fragment)).transpose()?;
        if ps.as_ref().is_some_and(|p| {
            p.root_signature.map(|r| r.hash()) != vs.root_signature.map(|r| r.hash())
        }) {
            return Err(Error::InvalidInput(
                "linked stages require the same global root signature".into(),
            ));
        }
        let layout = LazyCell::new(preflight);
        let pair = if self.policy == CompilerPolicy::PreferNative {
            // Include both full requests. A caller can change a compile option
            // without changing the portable recipe (for example pixel exports).
            let key = graphics_group_key(recipe_key, &self.fingerprint, &vs, ps.as_ref());
            let route = LazyCell::new(|| {
                if self.approved(recipe_key) == Some(false) {
                    return Ok(Route::Reference);
                }
                let stages = std::iter::once(&vs)
                    .chain(ps.as_ref())
                    .map(|s| self.check_native(s));
                choose_group(
                    recipe_key,
                    self.approved(recipe_key),
                    std::iter::once((*layout).clone()).chain(stages),
                )
            });
            let build =
                |req: &CompileRequest<'_>| self.compile_routed(req, Some(key), || (*route).clone());
            (build(&vs)?, ps.as_ref().map(build).transpose()?)
        } else {
            if self.policy == CompilerPolicy::Native {
                (*layout).clone()?;
            }
            (
                self.compile(&vs)?,
                ps.as_ref().map(|r| self.compile(r)).transpose()?,
            )
        };
        let native = pair.0.producer.is_native();
        if pair
            .1
            .as_ref()
            .is_some_and(|p| p.producer.is_native() != native)
        {
            return Err(Error::Io(format!(
                "incompatible producers for linked recipe {recipe_key:032x}"
            )));
        }
        if native {
            (*layout).clone()?;
            if let (Some(request), Some(pixel)) = (ps.as_ref(), pair.1.as_ref()) {
                ordered::check(&vs, &pair.0, request, pixel)?;
            }
        }
        self.check_approval(recipe_key, &pair.0)?;
        if let Some(p) = &pair.1 {
            self.check_approval(recipe_key, p)?;
        }
        Ok(pair)
    }
}
