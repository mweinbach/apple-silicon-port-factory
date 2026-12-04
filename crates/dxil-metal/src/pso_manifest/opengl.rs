//! An OpenGL link uses either vertex + fragment or a single compute stage.
//! Vertex packing, color format and topology class are fixed by ABI 1. The
//! remaining supported raster and binding state is set when encoding a draw.
use super::{BinReader, BinWriter};
use crate::{
    hash::hash128,
    manifest::{ManifestEntry, ManifestKind},
    spirv_metal::opengl as gl,
    CompiledShader, ShaderPipeline, ShaderStage,
};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenGlStage {
    pub source_hash: u128,
    pub optimize: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenGlRecipe {
    Graphics {
        vertex: OpenGlStage,
        fragment: OpenGlStage,
    },
    Compute {
        compute: OpenGlStage,
    },
}

impl OpenGlStage {
    fn entry(self, stage: ShaderStage) -> ManifestEntry {
        ManifestEntry::portable(
            ManifestKind::OpenGl {
                optimize: self.optimize,
            },
            self.source_hash,
            stage,
        )
        .expect("a GL recipe only contains supported stages")
    }

    fn encode(self, w: &mut BinWriter) {
        w.u128(self.source_hash).bool(self.optimize);
    }

    fn decode(r: &mut BinReader<'_>) -> Result<Self, String> {
        Ok(Self {
            source_hash: r.u128()?,
            optimize: r.bool()?,
        })
    }
}

impl OpenGlRecipe {
    fn from_metadata(
        stages: &[(ShaderStage, &gl::StageMetadata)],
    ) -> Result<(Self, gl::ProgramLayout), String> {
        let layout = gl::link_metadata(stages).map_err(|e| e.to_string())?;
        let request = |m: &gl::StageMetadata| OpenGlStage {
            source_hash: m.original_hash,
            optimize: m.optimize,
        };
        // link_metadata has checked the group, stage order and fixed draw ABI.
        let recipe = match stages {
            [(_, v), (_, f)] => Self::Graphics {
                vertex: request(v),
                fragment: request(f),
            },
            [(_, c)] => Self::Compute {
                compute: request(c),
            },
            _ => return Err("invalid OpenGL link group".into()),
        };
        Ok((recipe, layout))
    }

    /// Capture the source used by the last successful compile. A shader object
    /// may already hold *different* text by the time the program links.
    pub fn from_compiled(stages: &[(&CompiledShader, &str)]) -> Result<Self, String> {
        let mut interfaces = Vec::new();
        for &(s, source) in stages {
            let meta = gl::validate_artifact(s).map_err(|e| e.to_string())?;
            if hash128(source.as_bytes()) != meta.original_hash {
                return Err("OpenGL capture source differs from compiled shader".into());
            }
            interfaces.push((s.stage, meta));
        }
        Self::from_metadata(&interfaces).map(|(recipe, _)| recipe)
    }

    pub fn is_compute(&self) -> bool {
        matches!(self, Self::Compute { .. })
    }

    /// Share exactly the same typed standalone requests with the offline kit.
    pub fn entries(&self) -> Vec<ManifestEntry> {
        match *self {
            Self::Graphics { vertex, fragment } => vec![
                vertex.entry(ShaderStage::Vertex),
                fragment.entry(ShaderStage::Fragment),
            ],
            Self::Compute { compute } => vec![compute.entry(ShaderStage::Compute)],
        }
    }

    /// Match original translations to this recorded program, then check the
    /// fixed draw ABI and cross-stage interface. No Metal tools or device.
    pub fn preflight(
        &self,
        stages: &[(ShaderStage, &gl::StageMetadata)],
    ) -> Result<gl::ProgramLayout, String> {
        let (actual, layout) = Self::from_metadata(stages)?;
        if *self != actual {
            return Err("OpenGL recipe does not match the original stages or optimization".into());
        }
        Ok(layout)
    }

    /// Also verify each exact library, its key, namespace and deployment.
    pub fn validate_prepared(
        &self,
        stages: &[&CompiledShader],
    ) -> Result<gl::ProgramLayout, String> {
        let interfaces = stages
            .iter()
            .map(|s| gl::validate_artifact(s).map(|m| (s.stage, m)))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        self.preflight(&interfaces)
    }

    /// Compile or strictly load the original inputs and check stage interfaces.
    /// This part of prewarming needs no GPU or root signature.
    pub fn compile(
        &self,
        pipe: &ShaderPipeline,
        mut read: impl FnMut(u128) -> Result<Vec<u8>, String>,
    ) -> Result<Vec<Arc<CompiledShader>>, String> {
        let mut shaders = Vec::new();
        for e in self.entries() {
            let bytes = read(e.dxil_hash)?;
            shaders.push(
                e.compile_portable(pipe, &bytes)
                    .map_err(|e| e.to_string())?,
            );
        }
        self.validate_prepared(&shaders.iter().map(AsRef::as_ref).collect::<Vec<_>>())?;
        Ok(shaders)
    }

    pub(super) fn encode(&self, w: &mut BinWriter) {
        w.u8(1); // fixed draw ABI
        w.bool(self.is_compute());
        match *self {
            Self::Graphics { vertex, fragment } => {
                vertex.encode(w);
                fragment.encode(w);
            }
            Self::Compute { compute } => compute.encode(w),
        }
    }

    pub(super) fn decode(r: &mut BinReader<'_>) -> Result<Self, String> {
        if r.u8()? != 1 {
            return Err("unsupported OpenGL recipe ABI".into());
        }
        if r.bool()? {
            Ok(Self::Compute {
                compute: OpenGlStage::decode(r)?,
            })
        } else {
            Ok(Self::Graphics {
                vertex: OpenGlStage::decode(r)?,
                fragment: OpenGlStage::decode(r)?,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pso_manifest::{decode_recipe, encode_recipe, PsoRecipe, KIND_OPENGL};

    #[test]
    fn recipes_have_only_original_stage_dependencies() {
        let a = OpenGlStage {
            source_hash: 7,
            optimize: true,
        };
        let b = OpenGlStage {
            source_hash: 8,
            optimize: false,
        };
        for (state, hashes) in [
            (
                OpenGlRecipe::Graphics {
                    vertex: a,
                    fragment: b,
                },
                vec![7, 8],
            ),
            (OpenGlRecipe::Compute { compute: b }, vec![8]),
        ] {
            let recipe = PsoRecipe::OpenGl {
                state: Box::new(state),
            };
            let mut actual = vec![];
            recipe.visit_blob_hashes(|h| actual.push(h));
            assert_eq!(actual, hashes);
            let bytes = encode_recipe(&recipe);
            assert_eq!(bytes[1], KIND_OPENGL);
            assert_eq!(decode_recipe(&bytes).unwrap().recipe, recipe);
            for i in 0..bytes.len() {
                assert!(decode_recipe(&bytes[..i]).is_err());
            }
            for i in [2, 3, bytes.len() - 1] {
                let mut bad = bytes.clone();
                bad[i] = 2;
                assert!(decode_recipe(&bad).is_err());
            }
        }
    }
}
