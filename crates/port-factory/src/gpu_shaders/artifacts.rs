//! Opt-in records for offline conversions. Keep the selected input and output
//! identities together, including on a cache hit. A successful record covers
//! one library and makes no claim about a linked pipeline or a runtime binding.
use super::ShaderCompileJob;
use crate::bundle_codesign::{hex_encode, sha256_bytes};
use crate::json_output::{JsonObj, JsonValue};
use dxil_metal::{CompiledShader, ShaderProducer, ShaderStage};

#[derive(Debug, Clone)]
pub struct BatchArtifact {
    pub input: String,
    pub offset: usize,
    pub format: &'static str,
    pub input_bytes: usize,
    pub input_sha256: [u8; 32],
    pub entry: Option<String>,
    pub profile: Option<String>,
    pub requested_stage: Option<ShaderStage>,
    pub result: Result<BatchLibrary, String>,
}

#[derive(Debug, Clone)]
pub struct BatchLibrary {
    pub producer: ShaderProducer,
    pub key: u128,
    pub function: String,
    pub stage: ShaderStage,
    pub metallib_bytes: usize,
    pub metallib_sha256: [u8; 32],
}

/// Release the library before the worker claims its next input. Retaining
/// compiled shader objects here would defeat the cache's memory limit.
pub(super) struct Product {
    pub stage: ShaderStage,
    pub bytes: usize,
    detail: Option<Box<BatchLibrary>>,
}

impl Product {
    pub fn new(shader: &CompiledShader, details: bool) -> Self {
        Self {
            stage: shader.stage,
            bytes: shader.metallib.len(),
            detail: details.then(|| {
                Box::new(BatchLibrary {
                    producer: shader.producer,
                    key: shader.key,
                    function: shader.function_name.clone(),
                    stage: shader.stage,
                    metallib_bytes: shader.metallib.len(),
                    metallib_sha256: sha256_bytes(&shader.metallib),
                })
            }),
        }
    }
}

/// Jobs for the same module are adjacent once sorted back into input order.
/// Hash a multi-entry module once. Only reuse a hash for the identical live slice.
#[derive(Default)]
pub(super) struct InputDigest<'a>(Option<(&'a [u8], [u8; 32])>);

impl<'a> InputDigest<'a> {
    fn hash(&mut self, bytes: &'a [u8]) -> [u8; 32] {
        if let Some((previous, digest)) = self.0 {
            if std::ptr::eq(previous, bytes) {
                return digest;
            }
        }
        let digest = sha256_bytes(bytes);
        self.0 = Some((bytes, digest));
        digest
    }

    pub fn record(
        &mut self,
        job: &ShaderCompileJob<'a>,
        name: &str,
        result: &mut Result<Product, String>,
    ) -> BatchArtifact {
        let (bytes, offset, format, entry, profile, requested_stage) = match job {
            ShaderCompileJob::Tokens(input) => (
                &input.bytes[..],
                0,
                "sm1-3",
                None,
                Some(input.version.to_string()),
                Some(input.version.stage),
            ),
            ShaderCompileJob::Dxbc {
                shader,
                entry_point,
                profile,
            } => (
                &shader.dxbc_bytes[..],
                shader.file_offset,
                if shader.is_sm4_5 { "dxbc" } else { "dxil" },
                Some(entry_point.clone()),
                Some(profile.clone()),
                None,
            ),
            ShaderCompileJob::Spirv { shader, entry } => (
                &shader.spirv_bytes[..],
                shader.file_offset,
                "spirv",
                Some(entry.name.clone()),
                Some(entry.profile.clone()),
                Some(entry.stage),
            ),
            ShaderCompileJob::Text {
                input,
                entry,
                stage,
            } => (
                input.text.as_bytes(),
                0,
                if input.glsl.is_some() { "glsl" } else { "wgsl" },
                Some((*entry).to_owned()),
                None,
                Some(*stage),
            ),
        };
        BatchArtifact {
            input: name.to_owned(),
            offset,
            format,
            input_bytes: bytes.len(),
            input_sha256: self.hash(bytes),
            entry,
            profile,
            requested_stage,
            result: match result {
                Ok(product) => Ok(*product.detail.take().expect("requested batch details")),
                Err(error) => Err(error.clone()),
            },
        }
    }
}

impl BatchArtifact {
    pub(super) fn json(&self) -> JsonValue {
        let (lib, err) = match &self.result {
            Ok(lib) => (
                JsonObj::new()
                    .str("producer", lib.producer.as_str())
                    .str("key", format!("{:032x}", lib.key))
                    .str("function", lib.function.clone())
                    .str("stage", format!("{:?}", lib.stage))
                    .usize("metallib_bytes", lib.metallib_bytes)
                    .str("metallib_sha256", hex_encode(&lib.metallib_sha256))
                    .build(),
                None,
            ),
            Err(error) => (JsonValue::Null, Some(error.clone())),
        };
        JsonObj::new()
            .str("input", self.input.clone())
            .usize("offset", self.offset)
            .str("format", self.format)
            .usize("input_bytes", self.input_bytes)
            .str("input_sha256", hex_encode(&self.input_sha256))
            .opt_str("entry", self.entry.clone())
            .opt_str("profile", self.profile.clone())
            .opt_str(
                "requested_stage",
                self.requested_stage.map(|s| format!("{s:?}")),
            )
            .val("library", lib)
            .opt_str("error", err)
            .build()
    }
}
