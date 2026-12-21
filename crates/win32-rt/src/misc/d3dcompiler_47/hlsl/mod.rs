//! Pure-Rust HLSL compiler targeting SM 4.0 / 4.1 / 5.0 DXBC (`SHDR`/`SHEX`,
//! `ISG1`/`OSG1`/`PSG1`, `RDEF`, optional `RTS0`) with retail MD5 signing, plus
//! standalone `rootsig_1_0` / `rootsig_1_1` blobs.
//!
//! Covers the supported vertex, pixel, geometry, hull, domain and compute HLSL
//! subset with zero external DXC tooling on both macOS and iOS. Syntax/semantic errors return
//! [`HlslError::Diagnostic`] (preserving `#line` guest filenames); profiles or
//! language constructs outside the native subset return
//! [`HlslError::Unsupported`] honestly so callers never receive fabricated
//! bytecode.

mod ast;
mod encode;
mod intrinsics;
mod lex;
mod lower;
mod parse;
mod rootsig;
mod stages;
mod types;

use super::compile::CompileOutcome;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Span {
    pub file: String,
    pub line: u32,
    pub col: u32,
}

impl Span {
    pub(super) fn fmt(&self, msg: &str) -> String {
        if self.file.is_empty() {
            format!("({}:{}): error: {msg}", self.line, self.col)
        } else {
            format!("{}({},{}): error: {msg}", self.file, self.line, self.col)
        }
    }
}

#[derive(Debug)]
pub(super) enum HlslError {
    /// A real HLSL compile error (never falls back to an external compiler).
    Diagnostic(String),
    /// A valid-looking profile or construct outside the native subset.
    Unsupported(String),
}

impl HlslError {
    pub(super) fn diag(span: &Span, msg: impl AsRef<str>) -> Self {
        Self::Diagnostic(span.fmt(msg.as_ref()))
    }

    pub(super) fn unsupported(span: &Span, msg: impl AsRef<str>) -> Self {
        Self::Unsupported(format!("{} (at {}:{})", msg.as_ref(), span.file, span.line))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Pixel,
    Vertex,
    Geometry,
    Hull,
    Domain,
    Compute,
}

impl Stage {
    pub(super) fn program_type(self) -> u32 {
        match self {
            Self::Pixel => 0,
            Self::Vertex => 1,
            Self::Geometry => 2,
            Self::Hull => 3,
            Self::Domain => 4,
            Self::Compute => 5,
        }
    }

    pub(super) fn rdef_target_hi(self) -> u16 {
        match self {
            Self::Pixel => 0xFFFF,
            Self::Vertex => 0xFFFE,
            Self::Geometry => 0x4753, // 'GS'
            Self::Hull => 0x4853,     // 'HS'
            Self::Domain => 0x4453,   // 'DS'
            Self::Compute => 0x4353,  // 'CS'
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Profile {
    pub stage: Stage,
    pub major: u8,
    pub minor: u8,
}

impl Profile {
    fn parse(target: &str) -> Result<Self, HlslError> {
        let t = target.trim().to_ascii_lowercase();
        let parts: Vec<&str> = t.split('_').collect();
        if parts.len() != 3 {
            return Err(HlslError::Unsupported(format!("shader target '{target}'")));
        }
        let (Ok(major), Ok(minor)) = (parts[1].parse::<u8>(), parts[2].parse::<u8>()) else {
            return Err(HlslError::Unsupported(format!("shader target '{target}'")));
        };
        let stage = match parts[0] {
            "ps" => Stage::Pixel,
            "vs" => Stage::Vertex,
            "gs" => Stage::Geometry,
            "hs" => Stage::Hull,
            "ds" => Stage::Domain,
            "cs" => Stage::Compute,
            "lib" | "rootsig" | "ms" | "as" | "fx" | "tx" => {
                return Err(HlslError::Unsupported(format!(
                    "shader profile '{target}' requires external DXC"
                )));
            }
            _ => return Err(HlslError::Diagnostic(format!("error: unknown shader target '{target}'"))),
        };
        if !matches!((major, minor), (4, 0) | (4, 1) | (5, 0)) {
            return Err(HlslError::Unsupported(format!(
                "shader model '{target}' (native compiler emits SM 4.0/4.1/5.0)"
            )));
        }
        if matches!(stage, Stage::Hull | Stage::Domain) && (major, minor) != (5, 0) {
            return Err(HlslError::Diagnostic(format!(
                "error: hull and domain shaders require SM 5.0 (got '{target}')"
            )));
        }
        Ok(Self { stage, major, minor })
    }
}

pub(super) const D3DCOMPILE_PACK_MATRIX_ROW_MAJOR: u32 = 1 << 3;
pub(super) const D3DCOMPILE_PACK_MATRIX_COLUMN_MAJOR: u32 = 1 << 4;

pub(super) fn rootsig_sentinel_suffix(target: &str, entrypoint: &str) -> Option<String> {
    let t = target.trim().to_ascii_lowercase();
    if (t == "rootsig_1_0" || t == "rootsig_1_1") && !entrypoint.is_empty() {
        Some(format!("{} {} {}", rootsig::SENTINEL_BEGIN, entrypoint, rootsig::SENTINEL_END))
    } else {
        None
    }
}

pub(super) fn compile(
    source: &str,
    source_name: &str,
    entrypoint: &str,
    target: &str,
    flags1: u32,
) -> Result<CompileOutcome, HlslError> {
    let tnorm = target.trim().to_ascii_lowercase();
    if tnorm == "rootsig_1_0" || tnorm == "rootsig_1_1" {
        let ver = if tnorm == "rootsig_1_0" {
            dxil_metal::root_signature::RootSignatureVersion::V1_0
        } else {
            dxil_metal::root_signature::RootSignatureVersion::V1_1
        };
        let bytecode = rootsig::compile_standalone(source, source_name, entrypoint, ver)?;
        return Ok(CompileOutcome { bytecode, warnings: String::new() });
    }
    let profile = Profile::parse(target)?;
    let row_major = (flags1 & D3DCOMPILE_PACK_MATRIX_ROW_MAJOR) != 0
        && (flags1 & D3DCOMPILE_PACK_MATRIX_COLUMN_MAJOR) == 0;
    let tokens = lex::tokenize(source, source_name)?;
    let module = parse::parse(&tokens)?;
    let bytes = lower::compile_module(&module, entrypoint, profile, flags1, row_major)?;
    Ok(CompileOutcome {
        bytecode: bytes,
        warnings: String::new(),
    })
}
