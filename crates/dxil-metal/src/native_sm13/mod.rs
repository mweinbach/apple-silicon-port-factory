//! Original Direct3D 8/9 shader tokens (SM1–3), independent of DXBC, MSC and Metal.
//!
//! [`translate`] accepts one complete little-endian function, including END. For
//! the lengthless COM API use [`collect_tokens`] with a checked guest reader.
//! Pair stages with [`validate_link`] before building a render pipeline. The
//! caller supplies vertex fetch, texture views, sampler state and a +0.5 pixel
//! viewport offset in both axes for the D3D8/9 integer pixel center convention.
//! Compile the returned MSL with safe math. See `docs/SM13.md` for limitations.

use crate::ShaderStage;
use std::fmt;

mod artifact;
mod decode;
mod emit;
mod ir;
mod verify;

pub use decode::collect_tokens;
pub use artifact::{artifact_key, compile_offline, read_artifact, Build, StageMetadata};
pub(crate) use artifact::{
    artifact_path, compile_for_namespace, decode_metadata, encode_metadata, request_key,
};
#[cfg(test)]
mod tests;

/// Increment when the MSL/encoder contract changes. No MSC reflection is synthesized.
pub const ABI_VERSION: u32 = 1;
pub const CONSTANT_BUFFER: usize = 0;
/// Metal vertex descriptors bind stream N at this base + N. Attribute numbers are vN.
pub const FIRST_VERTEX_BUFFER: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Invalid,
    Unsupported,
}

/// Word offsets include the version token at zero.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub word: usize,
    pub message: String,
}
impl Error {
    fn invalid(word: usize, message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Invalid,
            word,
            message: message.into(),
        }
    }
    fn unsupported(word: usize, message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Unsupported,
            word,
            message: message.into(),
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "SM1–3 {:?} at word {} (byte {}): {}",
            self.kind,
            self.word,
            self.word * 4,
            self.message
        )
    }
}
impl std::error::Error for Error {}
type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version {
    pub stage: ShaderStage,
    pub major: u8,
    pub minor: u8,
}
impl Version {
    fn entry_point(self) -> &'static str {
        if self.vertex() {
            "sm13_vertex"
        } else {
            "sm13_pixel"
        }
    }
    fn vertex(self) -> bool {
        self.stage == ShaderStage::Vertex
    }
    fn early_pixel(self) -> bool {
        !self.vertex() && self.major == 1 && self.minor < 4
    }
    fn floats(self) -> u16 {
        if self.vertex() {
            256
        } else {
            match self.major {
                1 => 8,
                2 => 32,
                _ => 224,
            }
        }
    }
    fn parse(token: u32) -> Result<Self> {
        let stage = match token >> 16 {
            0xfffe => ShaderStage::Vertex,
            0xffff => ShaderStage::Fragment,
            _ => {
                return Err(Error::invalid(
                    0,
                    format!("expected a VS/PS version token, got {token:#010x}"),
                ))
            }
        };
        let v = Self {
            stage,
            major: (token >> 8) as u8,
            minor: token as u8,
        };
        match (v.major, v.minor) {
            (1, 0..=1) | (2, 0..=1) | (3, 0) => Ok(v),
            (1, 2..=4) if !v.vertex() => Ok(v),
            _ => Err(Error::unsupported(0, format!("shader profile {v}"))),
        }
    }
}
impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}_{}_{}",
            if self.vertex() { "vs" } else { "ps" },
            self.major,
            self.minor
        )
    }
}

/// Header recognition only. Use `translate` to validate instruction support.
pub fn detect(bytes: &[u8]) -> Option<Version> {
    Version::parse(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?)).ok()
}

/// Numeric D3DDECLUSAGE and UsageIndex. Old implicit outputs and PS inputs are
/// normalized to the same semantics as SM3 DCLs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Semantic {
    pub usage: u8,
    pub index: u8,
}
impl Semantic {
    pub const POSITION: Self = Self { usage: 0, index: 0 };
    pub const fn texcoord(index: u8) -> Self {
        Self { usage: 5, index }
    }
    pub const fn color(index: u8) -> Self {
        Self { usage: 10, index }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Register {
    Temp(u16),
    Input(u16),
    Float(u16),
    Address,
    Texture(u16),
    /// Original interpolator before a ps_1_1–1_3 texture operation overwrites tN.
    Coord(u16),
    Position,
    Color(u16),
    Output(u16),
    Int(u16),
    Target(u16),
    Depth,
    Sampler(u16),
    Bool(u16),
    VPos,
    VFace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Io {
    pub register: Register,
    /// None for positional VS1 inputs or built-in pixel inputs.
    pub semantic: Option<Semantic>,
    /// Components actually read or written, x = bit 0.
    pub mask: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dimension {
    D2,
    Cube,
    Volume,
}

/// sN uses Metal texture(N) and sampler(N) in the corresponding stage. SM1
/// has no dimension token. Its current specialization requires a 2D texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SamplerBinding {
    pub register: u16,
    pub dimension: Dimension,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bindings {
    /// External registers only. DEF, DEFI and DEFB values are embedded in MSL.
    pub floats: Vec<u16>,
    pub ints: Vec<u16>,
    pub bools: Vec<u16>,
    /// Relative access requires the whole float register bank (including holes).
    pub relative_floats: bool,
    pub samplers: Vec<SamplerBinding>,
}
impl Bindings {
    fn counts(&self) -> (usize, usize, usize) {
        let count = |v: &[u16]| v.iter().max().map_or(0, |&x| x as usize + 1);
        (
            if self.relative_floats {
                256
            } else {
                count(&self.floats)
            },
            count(&self.ints),
            count(&self.bools),
        )
    }
    /// Stage-local buffer(0) contains float4, int4 and 32-bit BOOL arrays in
    /// that order, each through its highest used register. Empty arrays vanish.
    pub fn constant_bytes(&self) -> usize {
        let (f, i, b) = self.counts();
        (16 * (f + i) + 4 * b).next_multiple_of(16)
    }
    /// Pack state set via Set*ShaderConstant*. An empty image needs no binding.
    /// Supply the full 256 float registers for relative access (zero-extend a
    /// shorter device bank after checking its directly referenced registers).
    pub fn pack_constants(
        &self,
        floats: &[[f32; 4]],
        ints: &[[i32; 4]],
        bools: &[i32],
    ) -> std::result::Result<Vec<u8>, String> {
        let (f, i, b) = self.counts();
        if floats.len() < f || ints.len() < i || bools.len() < b {
            return Err(format!(
                "need {f} float4, {i} int4 and {b} BOOL shader constants"
            ));
        }
        let mut bytes = Vec::with_capacity(self.constant_bytes());
        for x in floats[..f].iter().flatten() {
            bytes.extend(x.to_le_bytes());
        }
        for x in ints[..i].iter().flatten().chain(&bools[..b]) {
            bytes.extend(x.to_le_bytes());
        }
        bytes.resize(self.constant_bytes(), 0);
        Ok(bytes)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Translation {
    pub version: Version,
    pub entry_point: &'static str,
    /// Empty when loaded as portable stage metadata. Sealed players do not need source.
    pub msl: String,
    pub inputs: Vec<Io>,
    pub outputs: Vec<Io>,
    pub bindings: Bindings,
    pub discards: bool,
    pub uses_derivatives: bool,
    /// Executable instructions before optimization, excluding declarations and comments.
    pub instructions: usize,
    /// Original word offsets removed by the optimization passes, in source order.
    pub eliminated: Vec<usize>,
}

impl Translation {
    /// Shared stage identity for Metal 4 with safe math and precise functions.
    /// Pass the exact function bytes supplied to `translate_with_options`.
    /// Different lowering options share a key only if the MSL is identical.
    /// An offline artifact cache must also key its target and toolchain. A PSO
    /// cache must include the paired stage, vertex layout and pipeline state.
    pub fn stage_key(&self, original_bytes: &[u8]) -> u128 {
        crate::hash::KeyHasher::new("native-sm13-msl4-safe-precise")
            .u32(ABI_VERSION)
            .bytes(original_bytes)
            .bytes(self.msl.as_bytes())
            .finish()
    }
}

pub fn translate(bytes: &[u8]) -> Result<Translation> {
    translate_with_options(bytes, true)
}

/// Pass false to obtain the checked reference lowering without optimization.
pub fn translate_with_options(bytes: &[u8], optimize: bool) -> Result<Translation> {
    if !bytes.len().is_multiple_of(4) || bytes.len() / 4 > decode::MAX_WORDS {
        return Err(Error::invalid(
            bytes.len() / 4,
            "expected at most 65536 complete little-endian DWORDs",
        ));
    }
    let words: Vec<_> = bytes
        .chunks_exact(4)
        .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
        .collect();
    compile(&words, optimize)
}

pub fn translate_words(words: &[u32]) -> Result<Translation> {
    compile(words, true)
}

fn compile(words: &[u32], optimize: bool) -> Result<Translation> {
    let mut program = decode::decode(words)?;
    let mut output = verify::analyze(&mut program, optimize)?;
    output.msl = emit::msl(&program, &output);
    Ok(output)
}

/// Check semantic linkage, including component masks, before asking Metal to
/// link two independently emitted libraries. Render state is checked separately.
pub fn validate_link(vs: &Translation, ps: &Translation) -> std::result::Result<(), String> {
    if !vs.version.vertex() || ps.version.stage != ShaderStage::Fragment {
        return Err("expected a vertex shader followed by a pixel shader".into());
    }
    if (vs.version.major == 3) != (ps.version.major == 3) {
        return Err(format!(
            "cannot mix SM3 and earlier stages ({} + {})",
            vs.version, ps.version
        ));
    }
    for input in &ps.inputs {
        if let Some(semantic) = input.semantic {
            if !vs
                .outputs
                .iter()
                .any(|o| o.semantic == Some(semantic) && o.mask & input.mask == input.mask)
            {
                return Err(format!(
                    "{} needs {semantic:?} mask {:#x} for {:?}, missing from {}",
                    ps.version, input.mask, input.register, vs.version
                ));
            }
        }
    }
    Ok(())
}
