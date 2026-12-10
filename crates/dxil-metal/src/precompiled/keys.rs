//! Optional inspection collected by the same pass that verifies a sealed
//! inventory. Reporting adds no file reads or shader compilation and does
//! not change process policy. Ordinary activation does not build these maps.

use super::{invalid, Bundle, Platform, VerifiedBundle};
use crate::{hash::hash128, wire, CompiledShader, ShaderProducer, ShaderStage};
use std::{collections::BTreeMap, io, path::Path};

/// The key in the request map is the recorded manifest identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestKey {
    pub input_hash: u128,
    pub expected_stage: Option<ShaderStage>,
    pub library_key: u128,
}

/// Identity of a verified cache entry. Only the full entry hash includes
/// the namespace-dependent key. These are diagnostic hashes, not signatures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LibraryIdentity {
    pub entry_hash: u128,
    pub entry_version: u8,
    pub stage: ShaderStage,
    pub producer: ShaderProducer,
    pub function_hash: u128,
    pub reflection_hash: u128,
    pub bindings_hash: Option<u128>,
    pub metallib_hash: u128,
    pub metallib_bytes: usize,
}

/// Requests can share a key. The library map also includes synthesized
/// and linked-only stages with no corresponding standalone request.
#[derive(Debug, Default)]
pub struct StandaloneKeys {
    pub manifest_hash: Option<u128>,
    pub requests: BTreeMap<u128, RequestKey>,
    pub libraries: BTreeMap<u128, LibraryIdentity>,
}

impl StandaloneKeys {
    pub(super) fn record_library(
        &mut self,
        shader: &CompiledShader,
        hash: u128,
        bytes: &[u8],
    ) -> io::Result<()> {
        let mut reflection = wire::Writer::default();
        wire::put_reflection(&mut reflection, &shader.reflection);
        let identity = LibraryIdentity {
            entry_hash: hash,
            entry_version: crate::cache::entry_version(bytes)
                .ok_or_else(|| invalid("unknown cache entry version"))?,
            stage: shader.stage,
            producer: shader.producer,
            function_hash: hash128(shader.function_name.as_bytes()),
            reflection_hash: hash128(&reflection.buf),
            bindings_hash: wire::native_binding_hash(shader),
            metallib_hash: hash128(&shader.metallib),
            metallib_bytes: shader.metallib.len(),
        };
        if self.libraries.insert(shader.key, identity).is_some() {
            return Err(invalid("duplicate sealed library key"));
        }
        Ok(())
    }
}

impl Bundle {
    /// Resolve a v2 standalone capture to its exact stored libraries. The
    /// complete sealed inventory must verify before any keys are returned.
    /// This does not activate a bundle, create a device or check GPU output.
    pub fn verify_standalone_keys(
        root: &Path,
        platform: Platform,
    ) -> io::Result<(VerifiedBundle, StandaloneKeys)> {
        let mut keys = StandaloneKeys::default();
        let verified = Self::verify_inventory(root, platform, Some(&mut keys))?;
        let n = verified.bundle.standalone_requests();
        if n == 0 {
            return Err(invalid("no standalone manifest in this shader inventory"));
        }
        if keys.manifest_hash.is_none()
            || n != keys.requests.len()
            || verified.producers.values().sum::<usize>() != keys.libraries.len()
            || keys
                .requests
                .values()
                .any(|r| !keys.libraries.contains_key(&r.library_key))
        {
            return Err(invalid("incomplete standalone library map"));
        }
        Ok((verified, keys))
    }
}
