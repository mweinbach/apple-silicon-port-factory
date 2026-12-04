//! Geometry and tessellation link stages that can require different entry
//! names and options on each compiler. A sealed lookup uses both sets of
//! options in one group key and learns the selected ABI from the artifacts.
use super::*;
use crate::CompileOptions;

pub struct LinkedStages<T> {
    pub vertex: T,
    pub tessellation: Option<(T, T)>,
    pub geometry: Option<T>,
    pub pixel: Option<T>,
}

impl<T> LinkedStages<T> {
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        std::iter::once(&self.vertex)
            .chain(self.tessellation.iter().flat_map(|(h, d)| [h, d]))
            .chain(&self.geometry)
            .chain(&self.pixel)
    }

    fn try_map<U>(
        &self,
        mut f: impl FnMut(ShaderStage, &T) -> Result<U, Error>,
    ) -> Result<LinkedStages<U>, Error> {
        use ShaderStage::*;
        Ok(LinkedStages {
            vertex: f(Vertex, &self.vertex)?,
            tessellation: match &self.tessellation {
                Some((h, d)) => Some((f(Hull, h)?, f(Domain, d)?)),
                None => None,
            },
            geometry: self.geometry.as_ref().map(|g| f(Geometry, g)).transpose()?,
            pixel: self.pixel.as_ref().map(|p| f(Fragment, p)).transpose()?,
        })
    }
}

/// Both compilers consume the same original shader, entry and root.
#[derive(Clone, Copy)]
pub struct StageVariants<'a> {
    pub reference: CompileRequest<'a>,
    pub native_options: &'a CompileOptions,
}

impl<'a> StageVariants<'a> {
    pub fn native(&self) -> CompileRequest<'a> {
        CompileRequest {
            options: self.native_options,
            ..self.reference
        }
    }
}

impl LinkedStages<StageVariants<'_>> {
    /// The caller normalizes the portable recipe before lookup. Include each
    /// stage tag so omitting a geometry or pixel shader is unambiguous.
    pub fn mixed_key(&self, recipe: u128, fingerprint: &str) -> Result<u128, Error> {
        let mut key = KeyHasher::new("port-factory/linked-emulation/v1");
        key.u128(recipe);
        self.try_map(|kind, s| {
            key.u32(kind.to_raw())
                .u128(s.reference.cache_key(fingerprint))
                .u128(s.native().cache_key(fingerprint));
            Ok(())
        })?;
        Ok(key.finish())
    }
}

impl ShaderPipeline {
    /// Build one coherent geometry or tessellation group. Return the renderer's
    /// checked layout only for a native result. Reference stage-in synthesis
    /// happens after this decision. A link or compilation failure is terminal.
    pub fn compile_emulated_graphics<C>(
        &self,
        recipe: u128,
        stages: &LinkedStages<StageVariants<'_>>,
        preflight: impl FnOnce() -> Result<C, Error>,
    ) -> Result<(LinkedStages<Arc<CompiledShader>>, Option<C>), Error> {
        if stages.geometry.is_none() && stages.tessellation.is_none() {
            return Err(Error::InvalidInput(
                "expected geometry or tessellation stages".into(),
            ));
        }
        let root = stages.vertex.reference.root_signature.map(|r| r.hash());
        let stages = stages.try_map(|kind, s| {
            let r = stage(&s.reference, kind)?;
            if r.root_signature.map(|r| r.hash()) != root || r.local_root_signature.is_some() {
                return Err(Error::InvalidInput(
                    "linked stages require the same global root".into(),
                ));
            }
            Ok(StageVariants {
                reference: r,
                native_options: s.native_options,
            })
        })?;
        let mut contract = None;
        let result;
        let native;
        {
            let layout = LazyCell::new(|| {
                contract = Some(preflight()?);
                Ok::<_, Error>(())
            });
            result = match self.policy {
                CompilerPolicy::Msc => stages.try_map(|_, s| self.compile(&s.reference))?,
                CompilerPolicy::Native => {
                    (*layout).clone()?;
                    stages.try_map(|_, s| self.compile(&s.native()))?
                }
                CompilerPolicy::PreferNative => {
                    let group = stages.mixed_key(recipe, &self.fingerprint)?;
                    let route = LazyCell::new(|| {
                        let approved = self.approved(recipe);
                        if approved == Some(false) {
                            return Ok(Route::Reference);
                        }
                        let checks = stages
                            .iter()
                            .map(|s| translate_for_dispatch(&s.native()).map(drop));
                        let mut decline = None;
                        for check in std::iter::once((*layout).clone()).chain(checks) {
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
                    });
                    stages.try_map(|_, s| {
                        self.compile_variant(&s.reference, s.native_options, Some(group), || {
                            (*route).clone()
                        })
                    })?
                }
            };
            native = result.vertex.producer.is_native();
            for s in result.iter() {
                self.check_approval(recipe, s)?;
                if s.producer.is_native() != native {
                    return Err(Error::Io(format!(
                        "incompatible producers for linked recipe {recipe:032x}"
                    )));
                }
            }
            if native {
                (*layout).clone()?;
            }
        }
        Ok((result, if native { contract } else { None }))
    }
}
