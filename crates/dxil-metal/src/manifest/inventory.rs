//! A coverage scan needs every occurrence and explicit losses. Normal playback
//! and append recovery still stop at the first damaged or unknown record.

use super::{decode_entry, encode_entry, hash128, xxh64, Error, Manifest};
use std::path::PathBuf;

pub struct ManifestInventory {
    pub records_sha256: [u8; 32],
    /// Only fully decoded records, with the ordinary verified blob accessors.
    pub manifest: Manifest,
    /// Original order, including duplicate, unsupported and damaged records.
    pub frames: Vec<ManifestFrame>,
}

pub struct ManifestFrame {
    pub offset: usize,
    pub bytes: usize,
    /// Hash of this exact byte range, including framing.
    pub hash: u128,
    /// Index into `manifest.entries`, or the reason these bytes were lost.
    pub entry: Result<usize, Error>,
}

/// Use the declared length to resume after a bad checksum or unsupported
/// payload. A truncated frame consumes the entire undecodable tail.
pub(super) fn frames(mut bytes: &[u8]) -> impl Iterator<Item = (&[u8], Result<&[u8], Error>)> {
    std::iter::from_fn(move || {
        if bytes.is_empty() {
            return None;
        }
        let size = bytes
            .first_chunk::<4>()
            .and_then(|len| (u32::from_le_bytes(*len) as usize).checked_add(12));
        let Some((frame, tail)) = size.and_then(|n| bytes.split_at_checked(n)) else {
            let tail = std::mem::take(&mut bytes);
            return Some((tail, Err(Error::Io("truncated manifest frame".into()))));
        };
        bytes = tail;
        let (payload, sum) = frame[4..].split_at(frame.len() - 12);
        let decoded = if xxh64(payload, 0).to_le_bytes() == sum {
            Ok(payload)
        } else {
            Err(Error::Io("manifest frame checksum mismatch".into()))
        };
        Some((frame, decoded))
    })
}

impl Manifest {
    /// Inspect one immutable byte snapshot. Reject noncanonical encodings in
    /// the report, including unknown option discriminants normalized by legacy
    /// readers. Callers must still verify referenced inputs and request keys.
    pub fn inventory(dir: impl Into<PathBuf>) -> Result<ManifestInventory, Error> {
        let dir = dir.into();
        let bytes = Self::records(&dir)?;
        let mut entries = Vec::new();
        let mut offset = 0;
        let frames = frames(&bytes)
            .map(|(frame, payload)| {
                let entry = payload.and_then(|payload| {
                    let e = decode_entry(payload)?;
                    if encode_entry(&e) != payload {
                        return Err(Error::Io("noncanonical manifest record".into()));
                    }
                    entries.push(e);
                    Ok(entries.len() - 1)
                });
                let row = ManifestFrame {
                    offset,
                    bytes: frame.len(),
                    hash: hash128(frame),
                    entry,
                };
                offset += frame.len();
                row
            })
            .collect();
        Ok(ManifestInventory {
            records_sha256: crate::air_tbuf::sha256(&bytes),
            manifest: Manifest { dir, entries },
            frames,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, CompileRequest, GpuFamily};

    #[test]
    fn key_history_is_for_input_validation_only() {
        let mut opts = CompileOptions::for_family(GpuFamily::Apple9);
        opts.min_macos = Some("27.0.0".into());
        let req = CompileRequest::new(b"original", None, &opts);
        // Fixed vectors for the original, converter-independent wire keys.
        for (old, revision) in [
            (0xdf3e1353bf8aebee8714f65b3d082a03, "air-tbuf/v2"),
            (0x8f697827e70c7490c78a2fc58af58e84, "air-tbuf/v6"),
        ] {
            assert_eq!(req.manifest_key_version(old), Some(revision));
            assert_ne!(req.cache_key(""), old);
        }
        assert_eq!(req.cache_key(""), 0x5eeb6b1a29f4f1aebda15a1bccbc8860);
        assert_eq!(
            req.manifest_key_version(req.cache_key("")),
            Some("air-tbuf/v8")
        );
        assert_eq!(req.manifest_key_version(req.cache_key("other")), None);
        assert_eq!(
            req.entry_point("different")
                .manifest_key_version(req.cache_key("")),
            None
        );
    }
}
