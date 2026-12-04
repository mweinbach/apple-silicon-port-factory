//! Portable D3D8/9 programmable pair. This recipe version describes exactly
//! one single-sample BGRA8 attachment and no depth/stencil attachment. All
//! dynamic data (vertices, constants, textures, samplers, regions) stays local.
use super::{BinReader, BinWriter};
use crate::{hash::hash128, native_sm13 as sm, CompiledShader, ShaderPipeline, ShaderStage};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageRequest {
    pub hash: u128,
    pub optimize: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VertexFetch {
    pub register: u16,
    pub stream: u16,
    pub offset: u32,
    pub format: u8,
    pub stride: u32,
}

/// Number of input bytes consumed by the supported D3DDECLTYPE values.
pub fn attribute_size(format: u8) -> Result<u32, String> {
    match format {
        0 | 4 | 5 | 6 | 8 | 9 | 11 | 15 => Ok(4),
        1 | 7 | 10 | 12 | 16 => Ok(8),
        2 => Ok(12),
        3 => Ok(16),
        f => Err(format!("unsupported vertex declaration type {f}")),
    }
}

/// Each triple is (D3DBLEND source, destination, D3DBLENDOP).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Blend {
    pub rgb: [u32; 3],
    pub alpha: [u32; 3],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sm13Recipe {
    pub vs: StageRequest,
    pub ps: StageRequest,
    /// Ordered by shader input register, independent of declaration order.
    pub attributes: Vec<VertexFetch>,
    /// D3DFMT_A8R8G8B8 (21) or D3DFMT_X8R8G8B8 (22).
    pub target_format: u32,
    pub write_mask: u8,
    pub blend: Option<Blend>,
}

impl Sm13Recipe {
    /// X8 must preserve opaque destination alpha throughout a draw.
    pub fn effective_mask(&self) -> Result<u8, String> {
        if self.write_mask > 15 {
            return Err("invalid D3DCOLORWRITEENABLE mask".into());
        }
        match self.target_format {
            21 => Ok(self.write_mask),
            22 => Ok(self.write_mask & 7),
            f => Err(format!("unsupported render target D3DFORMAT {f}")),
        }
    }

    fn check_state(&self) -> Result<(), String> {
        self.effective_mask()?;
        if let Some(b) = self.blend {
            for [src, dst, op] in [b.rgb, b.alpha] {
                if !(1..=11).contains(&src) || !(1..=11).contains(&dst) || !(1..=5).contains(&op) {
                    return Err(format!(
                        "unsupported SM1–3 blend factors or operation ({src}, {dst}, {op})"
                    ));
                }
            }
        }
        let mut strides = [None; 16];
        let mut prev = None;
        for a in &self.attributes {
            if a.register >= 16 || prev.is_some_and(|p| p >= a.register) {
                return Err("unordered, duplicate or invalid SM1–3 attribute register".into());
            }
            prev = Some(a.register);
            let slot = strides
                .get_mut(a.stream as usize)
                .ok_or("stream index exceeds 15")?;
            let width = attribute_size(a.format)?;
            if slot.replace(a.stride).is_some_and(|s| s != a.stride)
                || !(4..=2048).contains(&a.stride)
                || !a.stride.is_multiple_of(4)
                || !a.offset.is_multiple_of(4)
                || a.offset.checked_add(width).is_none_or(|n| n > a.stride)
            {
                return Err(format!(
                    "v{} out of range or invalid stride in stream {}",
                    a.register, a.stream
                ));
            }
        }
        Ok(())
    }

    /// Run the same linkage and layout checks for offline preparation and draw.
    pub fn validate(&self, vs: &sm::Translation, ps: &sm::Translation) -> Result<(), String> {
        self.check_state()?;
        sm::validate_link(vs, ps)?;
        if ps.outputs.len() != 1 || ps.outputs[0].semantic != Some(sm::Semantic::color(0)) {
            return Err("native draw requires one color output and no shader depth".into());
        }
        if !self
            .attributes
            .iter()
            .map(|a| sm::Register::Input(a.register))
            .eq(vs.inputs.iter().map(|i| i.register))
        {
            return Err("vertex layout does not match the SM1–3 shader inputs".into());
        }
        for stage in [vs, ps] {
            if let Some(s) = stage
                .bindings
                .samplers
                .iter()
                .find(|s| s.dimension != sm::Dimension::D2)
            {
                return Err(format!(
                    "{} s{} requires {:?}, native draw supports 2D textures",
                    stage.version, s.register, s.dimension
                ));
            }
        }
        Ok(())
    }

    /// Build or resolve both exact libraries without a destination GPU. A
    /// portable pair is self-contained even if no standalone capture exists.
    pub fn prepare(
        &self,
        pipeline: &ShaderPipeline,
        read_blob: impl Fn(u128) -> Result<Vec<u8>, String>,
    ) -> Result<[Arc<CompiledShader>; 2], String> {
        self.resolve(read_blob, |bytes, stage, optimize| {
            pipeline.compile_sm13(bytes, stage, optimize)
        })
    }

    /// Verify both artifacts against the export root alone, including the
    /// recorded linkage and fetch layout, without initializing the runtime.
    pub fn read(
        &self,
        root: &std::path::Path,
        namespace: &str,
        read_blob: impl Fn(u128) -> Result<Vec<u8>, String>,
    ) -> Result<[Arc<CompiledShader>; 2], String> {
        self.resolve(read_blob, |bytes, stage, optimize| {
            sm::read_artifact(root, namespace, bytes, stage, optimize).map(Arc::new)
        })
    }

    /// Resolve only previously compiled entries even when the caller is
    /// predicting cache coverage before the global pipeline opens.
    pub fn load(
        &self,
        read_blob: impl Fn(u128) -> Result<Vec<u8>, String>,
    ) -> Result<[Arc<CompiledShader>; 2], String> {
        self.resolve(read_blob, ShaderPipeline::load_sm13)
    }

    fn resolve(
        &self,
        read_blob: impl Fn(u128) -> Result<Vec<u8>, String>,
        stage: impl Fn(&[u8], ShaderStage, bool) -> Result<Arc<CompiledShader>, crate::Error>,
    ) -> Result<[Arc<CompiledShader>; 2], String> {
        self.check_state()?;
        let load = |s: StageRequest, expected| {
            let bytes = read_blob(s.hash)?;
            if hash128(&bytes) != s.hash {
                return Err(format!(
                    "SM1–3 {expected:?} input {:032x} hash mismatch",
                    s.hash
                ));
            }
            stage(&bytes, expected, s.optimize).map_err(|e| e.to_string())
        };
        let vs = load(self.vs, ShaderStage::Vertex)?;
        let ps = load(self.ps, ShaderStage::Fragment)?;
        if vs.sm13_build().map_err(|e| e.to_string())?.profile_key()
            != ps.sm13_build().map_err(|e| e.to_string())?.profile_key()
        {
            return Err("SM1–3 stages have different compiler or deployment profiles".into());
        }
        self.validate(
            vs.sm13().map_err(|e| e.to_string())?,
            ps.sm13().map_err(|e| e.to_string())?,
        )?;
        Ok([vs, ps])
    }

    /// Same unframed bytes as `encode_recipe`, also used on the draw path.
    pub fn payload(&self) -> Vec<u8> {
        let mut w = BinWriter::default();
        w.u8(super::RECORD_VERSION).u8(super::KIND_SM13).u8(1);
        for s in [self.vs, self.ps] {
            w.u128(s.hash).bool(s.optimize);
        }
        w.u32(self.attributes.len() as u32);
        for a in &self.attributes {
            w.u32(a.register.into())
                .u32(a.stream.into())
                .u32(a.offset)
                .u8(a.format)
                .u32(a.stride);
        }
        w.u32(self.target_format)
            .u8(self.write_mask)
            .bool(self.blend.is_some());
        if let Some(b) = self.blend {
            for n in b.rgb.into_iter().chain(b.alpha) {
                w.u32(n);
            }
        }
        w.buf
    }

    pub(super) fn decode(r: &mut BinReader<'_>) -> Result<Self, String> {
        if r.u8()? != 1 {
            return Err("unsupported SM1–3 recipe version".into());
        }
        let mut stage = || {
            Ok::<_, String>(StageRequest {
                hash: r.u128()?,
                optimize: r.bool()?,
            })
        };
        let vs = stage()?;
        let ps = stage()?;
        let n = r.u32()?;
        if n > 16 {
            return Err("too many SM1–3 attributes".into());
        }
        let mut attributes = Vec::new();
        for _ in 0..n {
            attributes.push(VertexFetch {
                register: r
                    .u32()?
                    .try_into()
                    .map_err(|_| "invalid attribute register")?,
                stream: r.u32()?.try_into().map_err(|_| "invalid stream index")?,
                offset: r.u32()?,
                format: r.u8()?,
                stride: r.u32()?,
            });
        }
        let target_format = r.u32()?;
        let write_mask = r.u8()?;
        let blend = if r.bool()? {
            Some(Blend {
                rgb: [r.u32()?, r.u32()?, r.u32()?],
                alpha: [r.u32()?, r.u32()?, r.u32()?],
            })
        } else {
            None
        };
        let state = Self {
            vs,
            ps,
            attributes,
            target_format,
            write_mask,
            blend,
        };
        state.check_state()?;
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pso_manifest::{decode_recipe, encode_recipe, PsoRecipe, KIND_SM13, RECORD_VERSION};

    fn pair() -> Sm13Recipe {
        Sm13Recipe {
            vs: StageRequest {
                hash: 10,
                optimize: false,
            },
            ps: StageRequest {
                hash: 20,
                optimize: true,
            },
            attributes: vec![VertexFetch {
                register: 2,
                stream: 5,
                offset: 4,
                format: 3,
                stride: 24,
            }],
            target_format: 22,
            write_mask: 15,
            blend: Some(Blend {
                rgb: [5, 6, 1],
                alpha: [2, 1, 1],
            }),
        }
    }

    fn encode(s: Sm13Recipe) -> Vec<u8> {
        encode_recipe(&PsoRecipe::Sm13 { state: Box::new(s) })
    }

    #[test]
    fn exact_pair_identity_and_no_root_dependency() {
        let s = pair();
        let bytes = encode(s.clone());
        assert_eq!(&bytes[..3], &[RECORD_VERSION, KIND_SM13, 1]);
        let e = decode_recipe(&bytes).unwrap();
        assert_eq!(e.recipe.root_sig_hash(), 0);
        assert_eq!(e.recipe.blob_hashes(), [10, 20]);
        assert_eq!(encode_recipe(&e.recipe), bytes);
        assert_eq!(s.effective_mask().unwrap(), 7);
        let mut keys = std::collections::HashSet::from([e.key]);
        let changes: &[fn(&mut Sm13Recipe)] = &[
            |p: &mut Sm13Recipe| p.vs.optimize = true,
            |p| p.ps.optimize = false,
            |p| p.ps.hash += 1,
            |p| p.attributes[0].register = 3,
            |p| p.attributes[0].stream = 4,
            |p| p.attributes[0].stride = 32,
            |p| p.attributes[0].offset = 0,
            |p| p.attributes[0].format = 2,
            |p| p.target_format = 21,
            |p| p.write_mask = 1,
            |p| p.blend.as_mut().unwrap().alpha[1] = 2,
            |p| p.blend = None,
        ];
        for change in changes {
            let mut other = s.clone();
            change(&mut other);
            assert!(keys.insert(decode_recipe(&encode(other)).unwrap().key));
        }
    }

    #[test]
    fn bad_layout_or_frame_is_never_a_different_pair() {
        let bytes = encode(pair());
        for n in 0..bytes.len() {
            assert!(decode_recipe(&bytes[..n]).is_err());
        }
        for (at, value) in [(2, 0), (19, 2), (37, 17)] {
            let mut bad = bytes.clone();
            bad[at] = value;
            assert!(decode_recipe(&bad).is_err());
        }
        let changes: &[fn(&mut Sm13Recipe)] = &[
            |p: &mut Sm13Recipe| p.attributes.push(p.attributes[0]),
            |p| p.attributes[0].register = 16,
            |p| p.attributes[0].stream = 16,
            |p| p.attributes[0].stride = 16,
            |p| p.attributes[0].offset = u32::MAX - 3,
            |p| p.attributes[0].format = 13,
            |p| p.target_format = 0,
            |p| p.write_mask = 16,
            |p| p.blend.as_mut().unwrap().rgb[0] = 0,
            |p| p.blend.as_mut().unwrap().alpha[2] = 6,
        ];
        for change in changes {
            let mut s = pair();
            change(&mut s);
            assert!(decode_recipe(&encode(s)).is_err());
        }
    }
}
