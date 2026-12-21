//! Additional request kinds use the same records.aw2m framing and export
//! machinery. The original v1 DXBC/DXIL payload and keys stay byte-identical.
use super::{io, write_once, ManifestEntry, ManifestWriter};
use crate::{
    hash::hash128,
    native_sm13,
    wire::{Reader, Writer},
    CompileOptions, CompiledShader, Error, GpuFamily, ShaderPipeline, ShaderStage,
};
use std::{path::PathBuf, sync::Arc};

pub(super) const VERSION: u8 = 2;
const SM13: u8 = 13;
const OPENGL: u8 = 14;
const VULKAN: u8 = 15;

/// Direct3D denotes the original DXIL/DXBC request (including its roots and
/// CompileOptions). Portable variants carry their own options here instead.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ManifestKind {
    Direct3D,
    Sm13 { optimize: bool },
    OpenGl { optimize: bool },
    Vulkan {
        entry: String,
        specialization: Vec<(u32, u32)>,
        optimize: bool,
        flip_y: bool,
        point_size: bool,
    },
}

impl ManifestEntry {
    pub fn input_path(&self) -> PathBuf {
        if self.kind == ManifestKind::Direct3D {
            return super::dxil_path(std::path::Path::new(""), self.dxil_hash);
        }
        let hex = format!("{:032x}", self.dxil_hash);
        PathBuf::from("inputs")
            .join(&hex[..2])
            .join(format!("{hex}.bin"))
    }

    /// Stable request identity includes the complete serialized input contract.
    /// The unused historical options never enter this key or open a GPU.
    pub fn portable(
        kind: ManifestKind,
        input_hash: u128,
        stage: ShaderStage,
    ) -> Result<Self, Error> {
        match kind {
            ManifestKind::Direct3D => {
                return Err(Error::InvalidInput(
                    "use ManifestWriter::record for DXBC/DXIL".into(),
                ))
            }
            ManifestKind::Sm13 { .. }
                if !matches!(stage, ShaderStage::Vertex | ShaderStage::Fragment) =>
            {
                return Err(Error::InvalidInput(
                    "expected an SM1–3 vertex or pixel stage".into(),
                ))
            }
            ManifestKind::OpenGl { .. }
                if !matches!(
                    stage,
                    ShaderStage::Vertex | ShaderStage::Fragment | ShaderStage::Compute
                ) =>
            {
                return Err(Error::InvalidInput(
                    "expected OpenGL vertex, fragment or compute".into(),
                ))
            }
            ManifestKind::Vulkan {
                ref entry,
                ref specialization,
                optimize,
                flip_y,
                point_size,
            } => {
                if !matches!(
                    stage,
                    ShaderStage::Vertex
                        | ShaderStage::Fragment
                        | ShaderStage::Compute
                        | ShaderStage::Amplification
                        | ShaderStage::Mesh
                ) {
                    return Err(Error::InvalidInput(
                        "expected Vulkan vertex, fragment, compute, task or mesh".into(),
                    ));
                }
                crate::spirv_metal::vulkan::StageOptions {
                    entry: entry.clone(),
                    specialization: specialization.clone(),
                    optimize,
                    flip_y,
                    point_size,
                }
                .validate()?;
            }
            _ => (),
        }
        let mut entry = Self {
            key: 0,
            kind,
            dxil_hash: input_hash,
            expected_stage: Some(stage),
            root_signature: None,
            local_root_signature: None,
            entry_point: None,
            options: CompileOptions::for_family(GpuFamily::Apple9),
        };
        entry.key = hash128(&encode(&entry));
        Ok(entry)
    }

    fn check_input(&self, bytes: &[u8]) -> Result<ShaderStage, Error> {
        let stage = self
            .expected_stage
            .ok_or_else(|| Error::InvalidInput("missing portable stage".into()))?;
        if *self != Self::portable(self.kind.clone(), hash128(bytes), stage)? {
            return Err(Error::InvalidInput(format!(
                "inconsistent portable request {:032x}",
                self.key
            )));
        }
        Ok(stage)
    }

    pub fn compile_portable(
        &self,
        pipe: &ShaderPipeline,
        bytes: &[u8],
    ) -> Result<Arc<CompiledShader>, Error> {
        let stage = self.check_input(bytes)?;
        match self.kind {
            ManifestKind::Sm13 { optimize } => pipe.compile_sm13(bytes, stage, optimize),
            ManifestKind::OpenGl { optimize } => pipe.compile_opengl(
                std::str::from_utf8(bytes)
                    .map_err(|e| Error::InvalidInput(format!("GLSL: {e}")))?,
                stage,
                optimize,
            ),
            ManifestKind::Vulkan {
                ref entry,
                ref specialization,
                optimize,
                flip_y,
                point_size,
            } => {
                let opts = crate::spirv_metal::vulkan::StageOptions {
                    entry: entry.clone(),
                    specialization: specialization.clone(),
                    optimize,
                    flip_y,
                    point_size,
                };
                pipe.compile_vulkan(bytes, stage, &opts)
            }
            ManifestKind::Direct3D => Err(Error::InvalidInput(
                "expected a portable stage request".into(),
            )),
        }
    }
}

pub(super) fn encode(entry: &ManifestEntry) -> Vec<u8> {
    let mut w = Writer::default();
    w.u8(VERSION).u128(entry.dxil_hash).u32(
        entry
            .expected_stage
            .unwrap_or(ShaderStage::Invalid)
            .to_raw(),
    );
    match entry.kind {
        ManifestKind::Sm13 { optimize } => {
            w.u8(SM13).bool(optimize);
        }
        ManifestKind::OpenGl { optimize } => {
            w.u8(OPENGL).bool(optimize);
        }
        ManifestKind::Vulkan {
            ref entry,
            ref specialization,
            optimize,
            flip_y,
            point_size,
        } => {
            w.u8(VULKAN);
            crate::spirv_metal::vulkan::StageOptions {
                entry: entry.clone(),
                specialization: specialization.clone(),
                optimize,
                flip_y,
                point_size,
            }
            .write_to(&mut w);
        }
        ManifestKind::Direct3D => unreachable!("DXBC/DXIL uses the v1 codec"),
    }
    w.buf
}

pub(super) fn decode(r: &mut Reader<'_>) -> Result<ManifestEntry, Error> {
    let hash = r.u128()?;
    let stage = ShaderStage::from_raw(r.u32()?);
    let kind = match r.u8()? {
        SM13 => ManifestKind::Sm13 {
            optimize: match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err(Error::Io("bad SM1–3 optimization flag".into())),
            },
        },
        OPENGL => ManifestKind::OpenGl {
            optimize: match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err(Error::Io("bad OpenGL optimization flag".into())),
            },
        },
        VULKAN => {
            let opts = crate::spirv_metal::vulkan::StageOptions::read_from(r)?;
            ManifestKind::Vulkan {
                entry: opts.entry,
                specialization: opts.specialization,
                optimize: opts.optimize,
                flip_y: opts.flip_y,
                point_size: opts.point_size,
            }
        }
        tag => return Err(Error::Io(format!("unknown portable stage kind {tag}"))),
    };
    if r.remaining() != 0 {
        return Err(Error::Io("trailing portable stage data".into()));
    }
    ManifestEntry::portable(kind, hash, stage)
}

impl ManifestWriter {
    /// Capture exact guest text, including shaders never attached to a program.
    pub fn record_opengl(
        &self,
        source: &str,
        stage: ShaderStage,
        optimize: bool,
    ) -> Result<bool, Error> {
        let bytes = source.as_bytes();
        let entry =
            ManifestEntry::portable(ManifestKind::OpenGl { optimize }, hash128(bytes), stage)?;
        self.record_portable(&entry, bytes)
    }

    pub fn record_vulkan(
        &self,
        spirv: &[u8],
        stage: ShaderStage,
        opts: &crate::spirv_metal::vulkan::StageOptions,
    ) -> Result<bool, Error> {
        opts.validate()?;
        let entry = ManifestEntry::portable(
            ManifestKind::Vulkan {
                entry: opts.entry.clone(),
                specialization: opts.specialization.clone(),
                optimize: opts.optimize,
                flip_y: opts.flip_y,
                point_size: opts.point_size,
            },
            hash128(spirv),
            stage,
        )?;
        self.record_portable(&entry, spirv)
    }

    pub fn record_portable(&self, entry: &ManifestEntry, bytes: &[u8]) -> Result<bool, Error> {
        entry.check_input(bytes)?;
        if self.seen.read().unwrap().contains(&entry.key) {
            return Ok(false);
        }
        let file = self.dir.join(entry.input_path());
        write_once(&file, bytes)?;
        if std::fs::read(&file).map_err(|e| io(&file, e))? != bytes {
            return Err(Error::Io(format!(
                "{}: existing input differs",
                file.display()
            )));
        }
        self.append_entry(entry)
    }

    /// Capture creation even for shaders that never form a drawn pair.
    pub fn record_sm13(
        &self,
        bytes: &[u8],
        expected: ShaderStage,
        optimize: bool,
    ) -> Result<bool, Error> {
        let actual = native_sm13::detect(bytes)
            .ok_or_else(|| Error::InvalidInput("invalid SM1–3 header".into()))?
            .stage;
        if actual != expected {
            return Err(Error::StageMismatch { expected, actual });
        }
        let entry =
            ManifestEntry::portable(ManifestKind::Sm13 { optimize }, hash128(bytes), expected)?;
        self.record_portable(&entry, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{manifest::Manifest, CompileRequest};
    use std::fs;

    #[test]
    fn export_preserves_old_requests_and_standalone_token_variants() {
        let root = std::env::temp_dir().join(format!("sm13-records-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let src = root.join("src");
        let dst = root.join("dst");
        let bytes: Vec<_> = [0xffff0101u32, 1, 0x800f0000, 0xa0e40003, 0xffff]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let w = ManifestWriter::open(&src).unwrap();
        let opts = CompileOptions::for_family(GpuFamily::Apple9);
        w.record(&CompileRequest::new(b"legacy", None, &opts))
            .unwrap();
        let legacy = fs::read(src.join("records.aw2m")).unwrap();
        for optimize in [false, true] {
            assert!(w
                .record_sm13(&bytes, ShaderStage::Fragment, optimize)
                .unwrap());
            assert!(!w
                .record_sm13(&bytes, ShaderStage::Fragment, optimize)
                .unwrap());
        }
        assert!(w.record_sm13(&bytes, ShaderStage::Vertex, true).is_err());
        drop(w);
        assert_eq!(
            Manifest::export_portable(std::slice::from_ref(&src), &dst).unwrap(),
            (3, 2)
        );
        assert!(fs::read(dst.join("records.aw2m"))
            .unwrap()
            .starts_with(&legacy));
        let m = Manifest::load_strict(&dst).unwrap();
        assert_eq!(m.dxil(&m.entries[0]).unwrap(), b"legacy");
        assert_ne!(m.entries[1].key, m.entries[2].key);
        for (e, optimize) in m.entries[1..].iter().zip([false, true]) {
            assert_eq!(e.kind, ManifestKind::Sm13 { optimize });
            assert_eq!(m.input(e).unwrap(), bytes);
            assert!(m.dxil(e).is_err());
            let mut b = encode(e);
            *b.last_mut().unwrap() = 2;
            assert!(super::super::decode_entry(&b).is_err());
        }
        fs::write(src.join(m.entries[1].input_path()), b"damaged").unwrap();
        assert!(Manifest::export_portable(&[src], &dst).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
