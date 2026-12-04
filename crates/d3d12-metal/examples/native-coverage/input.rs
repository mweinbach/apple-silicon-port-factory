//! The runtime may consume a clean prefix. For coverage we must retain even
//! opaque frames in the denominator and keep reading after an unknown kind.
use crate::report::{Blocker, Category, Key, Phase};
use dxil_metal::{
    hash::{hash128, xxh64},
    pso_manifest::{decode_recipe, PortablePsoManifest, PsoRecipe, RECORDS_FILE, RECORD_VERSION},
};
use serde::Serialize;
use std::{
    collections::BTreeMap, fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt, path::Path,
};

#[derive(Debug, Serialize)]
pub struct Wire {
    pub offset: usize,
    pub framed_bytes: usize,
    pub version: Option<u8>,
    pub kind: Option<u8>,
    pub occurrences: usize,
}

pub struct Frame {
    pub wire: Wire,
    pub recipe: Result<PsoRecipe, Blocker>,
}

pub struct Input {
    pub records_hash: Key,
    pub frames: BTreeMap<Key, Frame>,
    pub frame_error: Option<String>,
    pub blobs: BTreeMap<Key, Result<Vec<u8>, String>>,
}

fn payload(bytes: &[u8]) -> Result<&[u8], &'static str> {
    let (len, rest) = bytes.split_first_chunk::<4>().ok_or("truncated length")?;
    let (data, tail) = rest
        .split_at_checked(u32::from_le_bytes(*len) as usize)
        .ok_or("truncated payload")?;
    let sum = tail.first_chunk::<8>().ok_or("truncated checksum")?;
    if xxh64(data, 0).to_le_bytes() != *sum {
        return Err("frame checksum mismatch");
    }
    Ok(data)
}

fn decode(data: &[u8]) -> Result<PsoRecipe, Blocker> {
    decode_recipe(data).map(|e| e.recipe).map_err(|message| {
        // Let the shared codec try every kind, including newly added ones.
        // Malformed known payloads must not masquerade as capability gaps.
        let category = if data.first().is_some_and(|v| *v != RECORD_VERSION)
            || message.starts_with("pso manifest: unknown kind ")
            || message.starts_with("unsupported render target D3DFORMAT ")
            || message.starts_with("unsupported SM1–3 blend factors or operation ")
            || message.starts_with("unsupported vertex declaration type ")
            || matches!(
                message.as_str(),
                "unsupported DXR recipe version"
                    | "unsupported DXR specialization"
                    | "unknown DXR stage"
                    | "unsupported DXR pipeline flags"
                    | "unsupported SM1–3 recipe version"
                    | "unsupported OpenGL recipe ABI"
            ) {
            Category::Unsupported
        } else {
            Category::Invalid
        };
        Blocker::new(category, Phase::Input, message)
    })
}

impl Input {
    pub fn load(dir: &Path) -> Result<Self, String> {
        // Use the portable reader for its regular-file checks and verified blob
        // reads. Its entries stop at the first unknown kind, so independently
        // walk a single snapshot for identities, offsets and framing errors.
        let manifest = PortablePsoManifest::load(dir)?;
        let mut bytes = Vec::new();
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(dir.join(RECORDS_FILE))
            .and_then(|mut f| f.read_to_end(&mut bytes))
            .map_err(|e| format!("reading {RECORDS_FILE}: {e}"))?;
        let mut result = Self {
            records_hash: Key(hash128(&bytes)),
            frames: BTreeMap::new(),
            frame_error: None,
            blobs: BTreeMap::new(),
        };
        let mut offset = 0;
        while offset < bytes.len() {
            let data = match payload(&bytes[offset..]) {
                Ok(data) => data,
                Err(e) => {
                    result.frame_error = Some(format!(
                        "{e} at byte {offset}, {} bytes unverified",
                        bytes.len() - offset
                    ));
                    break;
                }
            };
            let framed_bytes = data.len() + 12;
            let key = Key(hash128(data));
            let frame = result.frames.entry(key).or_insert_with(|| Frame {
                wire: Wire {
                    offset,
                    framed_bytes,
                    version: data.first().copied(),
                    kind: data.get(1).copied(),
                    occurrences: 0,
                },
                recipe: decode(data),
            });
            let first = frame.wire.offset;
            if bytes[first..first + frame.wire.framed_bytes] != bytes[offset..offset + framed_bytes]
            {
                return Err(format!("different records share portable key {key}"));
            }
            frame.wire.occurrences += 1;
            offset += framed_bytes;
        }
        if bytes.is_empty() {
            result.frame_error = Some("empty records.p2m".into());
        }

        // Verify *all* references, including later stages of rejected groups,
        // before translation. Keep the verified bytes for every subsequent use.
        for frame in result.frames.values() {
            if let Ok(recipe) = &frame.recipe {
                recipe.visit_blob_hashes(|h| {
                    result.blobs.entry(Key(h)).or_insert_with(|| {
                        manifest.read_blob(h).map_err(|s| {
                            // Preserve the reason without embedding the capture root.
                            s.replace(&format!("{}/", dir.display()), "<manifest>/")
                        })
                    });
                });
            }
        }
        Ok(result)
    }
}
