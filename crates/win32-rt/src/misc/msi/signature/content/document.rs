// SPDX-License-Identifier: LGPL-2.1-or-later
//! The installer SIP uses encoded directory names. Normalizing the MSI
//! table names first would change sibling order and the signed metadata.

use super::*;
use crate::misc::bcrypt::IncrementalDigest;
use std::io::{Cursor, Read};
use std::time::{SystemTime, UNIX_EPOCH};

const SIGNATURE: &str = "\u{5}DigitalSignature";
const EXTENDED: &str = "\u{5}MsiDigitalSignatureEx";
const TRANSFORM: [u8; 16] = guid("000c1082-0000-0000-c000-000000000046").to_bytes();
type File<'a> = ms_cfb::CompoundFile<Cursor<&'a [u8]>>;

fn timestamp(t: SystemTime) -> Checked<[u8; 8]> {
    let elapsed = match t.duration_since(UNIX_EPOCH) {
        Ok(value) => value.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    };
    let ticks = u64::try_from(elapsed / 100 + 116_444_736_000_000_000).map_err(|_| BAD_DIGEST)?;
    Ok(ticks.to_le_bytes())
}

fn metadata(output: &mut IncrementalDigest, item: &ms_cfb::Entry, name: &[u8]) -> Checked<()> {
    if !item.is_root() {
        output.update(name);
    }
    if item.is_stream() {
        let length = u32::try_from(item.len()).map_err(|_| BAD_DIGEST)?;
        output.update(&length.to_le_bytes());
    } else {
        output.update(&item.clsid().to_bytes_le());
    }
    output.update(&item.state_bits().to_le_bytes());
    if !item.is_root() {
        output.update(&timestamp(item.created())?);
        output.update(&timestamp(item.modified())?);
    }
    Ok(())
}

fn hash_stream(
    file: &mut File<'_>,
    entry: &ms_cfb::Entry,
    hash: &mut IncrementalDigest,
) -> Checked<()> {
    let mut stream = file.open_stream(entry.path()).map_err(|_| BAD_DIGEST)?;
    let mut scratch = [0u8; 16_384];
    let mut left = entry.len() as usize;
    while left > 0 {
        let next = left.min(scratch.len());
        stream
            .read_exact(&mut scratch[..next])
            .map_err(|_| BAD_DIGEST)?;
        hash.update(&scratch[..next]);
        left -= next;
    }
    Ok(())
}

struct Budget {
    entries: usize,
    bytes: u64,
}

fn visit(
    file: &mut File<'_>,
    parent: &ms_cfb::Entry,
    depth: usize,
    budget: &mut Budget,
    hash: &mut IncrementalDigest,
    prehash: bool,
) -> Checked<()> {
    if depth >= 32 {
        return Err(UNKNOWN_PROVIDER);
    }
    let mut sorted = BTreeMap::new();
    for item in file.read_storage(parent.path()).map_err(|_| BAD_DIGEST)? {
        budget.entries = budget.entries.checked_sub(1).ok_or(UNKNOWN_PROVIDER)?;
        if depth == 0 && matches!(item.name(), SIGNATURE | EXTENDED) {
            if !item.is_stream() {
                return Err(BAD_DIGEST);
            }
            continue;
        }
        let encoded: Vec<u8> = item
            .name()
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        if sorted.insert(encoded, item).is_some() {
            return Err(BAD_DIGEST);
        }
    }
    for (name, entry) in sorted {
        if prehash {
            metadata(hash, &entry, &name)?;
        }
        if entry.is_stream() {
            budget.bytes = budget.bytes.checked_sub(entry.len()).ok_or(BAD_DIGEST)?;
            if !prehash {
                hash_stream(file, &entry, hash)?;
            }
        } else {
            visit(file, &entry, depth + 1, budget, hash, prehash)?;
        }
    }
    if !prehash {
        hash.update(&parent.clsid().to_bytes_le());
    }
    Ok(())
}

fn fingerprint(
    file: &mut File<'_>,
    size: usize,
    algorithm: Digest,
    prehash: bool,
    prefix: &[u8],
) -> Checked<Vec<u8>> {
    let mut budget = Budget {
        entries: 65_536,
        bytes: size as u64,
    };
    let root = file.root_entry();
    let mut hash = IncrementalDigest::new(algorithm);
    if prehash {
        metadata(&mut hash, &root, &[])?;
    } else {
        hash.update(prefix);
    }
    visit(file, &root, 0, &mut budget, &mut hash, prehash)?;
    Ok(hash.finalize_clone())
}

fn bytes(file: &mut File<'_>, name: &str, size: usize) -> Checked<Vec<u8>> {
    let mut data = Vec::new();
    data.try_reserve_exact(size).map_err(|_| E_OUTOFMEMORY)?;
    data.resize(size, 0);
    file.open_stream(name)
        .map_err(|_| BAD_DIGEST)?
        .read_exact(&mut data)
        .map_err(|_| BAD_DIGEST)?;
    Ok(data)
}

pub(super) fn signature(data: &[u8]) -> Checked<Vec<u8>> {
    let mut file = ms_cfb::CompoundFile::open_strict(Cursor::new(data)).map_err(|_| FAILED)?;
    let mut signature = None;
    let mut extended = None;
    for item in file.read_root_storage() {
        let len = item.len() as usize;
        match item.name() {
            SIGNATURE => signature = Some(len),
            EXTENDED => extended = Some(len),
            _ => (),
        }
    }
    let len = signature.ok_or(NO_SIGNATURE)?;
    if len == 0 || len > data.len().min(MAX_SIGNATURE) {
        return Err(BAD_DIGEST);
    }
    if !matches!(
        file.root_entry().clsid().to_bytes_le(),
        compound::DATABASE | compound::PATCH | TRANSFORM
    ) {
        return Err(UNKNOWN_PROVIDER);
    }
    let signature = bytes(&mut file, SIGNATURE, len)?;
    let (algorithm, expected) = indirect(&signature, true)?;
    let metadata = if let Some(len) = extended {
        if len != algorithm.len() {
            return Err(BAD_DIGEST);
        }
        let actual = fingerprint(&mut file, data.len(), algorithm, true, &[])?;
        if actual != bytes(&mut file, EXTENDED, len)? {
            return Err(BAD_DIGEST);
        }
        actual
    } else {
        Vec::new()
    };
    if fingerprint(&mut file, data.len(), algorithm, false, &metadata)? != expected {
        return Err(BAD_DIGEST);
    }
    Ok(signature)
}
