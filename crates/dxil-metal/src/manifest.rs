//! Record original shader requests independently of the chosen compiler. A
//! later build can replay them for another target, including handles created
//! without ever drawing. Use [`Manifest::input`] for the original bytes.
//!
//! Layout of a manifest directory:
//! - `records.aw2m`: append-only records, each `u32 len | payload | u64 xxh64(payload)`;
//!   development reads recover a valid prefix and strict reads reject damage.
//! - `dxil/<xx>/<hash128>.dxil`: DXIL containers, content-addressed.
//! - `inputs/<xx>/<hash128>.bin`: original non-DXBC stage inputs (v2 records).
//! - `rs/<hash128>.rts0`: root signatures (canonical RTS0), keyed by
//!   [`RootSignature::hash`].
//!
//! [`ShaderPipeline::global`](crate::ShaderPipeline::global) records every
//! [`compile`](crate::ShaderPipeline::compile) automatically (see [`ManifestWriter::from_env`]);
//! other pipelines can opt in with [`ShaderPipeline::set_manifest`](crate::ShaderPipeline::set_manifest).

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use crate::compiler::{CompileOptions, CompileRequest};
use crate::hash::{hash128, xxh64};
use crate::reflection::ShaderStage;
use crate::root_signature::RootSignature;
use crate::wire::{self, Reader, Writer};
use crate::Error;

mod inventory;
pub use inventory::{ManifestFrame, ManifestInventory};
mod portable;
pub use portable::ManifestKind;

pub(crate) const RECORDS: &str = "records.aw2m";
const RECORD_VERSION: u8 = 1;

/// One recorded compile request.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ManifestEntry {
    pub kind: ManifestKind,
    /// Converter-independent request key (cache key without the converter fingerprint).
    pub key: u128,
    /// Hash of the original input. The historical field name also covers
    /// non-DXBC requests. Use `Manifest::input` to resolve the correct store.
    pub dxil_hash: u128,
    pub root_signature: Option<u128>,
    pub local_root_signature: Option<u128>,
    pub entry_point: Option<String>,
    pub expected_stage: Option<ShaderStage>,
    pub options: CompileOptions,
}

fn io(path: &Path, e: std::io::Error) -> Error {
    Error::Io(format!("{}: {e}", path.display()))
}

fn dxil_path(dir: &Path, hash: u128) -> PathBuf {
    let hex = format!("{hash:032x}");
    dir.join("dxil").join(&hex[..2]).join(format!("{hex}.dxil"))
}

pub(crate) fn rs_path(dir: &Path, hash: u128) -> PathBuf {
    dir.join("rs").join(format!("{hash:032x}.rts0"))
}

fn write_once(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    if path.exists() {
        return Ok(());
    }
    crate::cache::write_atomic(path, bytes).map_err(|e| io(path, e))
}

fn encode_entry(e: &ManifestEntry) -> Vec<u8> {
    if e.kind != ManifestKind::Direct3D {
        return portable::encode(e);
    }
    let mut w = Writer::default();
    w.u8(RECORD_VERSION).u128(e.key).u128(e.dxil_hash);
    for h in [e.root_signature, e.local_root_signature] {
        match h {
            Some(h) => w.u8(1).u128(h),
            None => w.u8(0),
        };
    }
    w.opt_str(e.entry_point.as_deref()).opt_u32(e.expected_stage.map(ShaderStage::to_raw));
    wire::put_options(&mut w, &e.options);
    w.buf
}

fn decode_entry(b: &[u8]) -> Result<ManifestEntry, Error> {
    let mut r = Reader::new(b);
    match r.u8()? {
        RECORD_VERSION => (),
        portable::VERSION => return portable::decode(&mut r),
        _ => return Err(Error::Io("manifest record: unknown version".into())),
    }
    let key = r.u128()?;
    let dxil_hash = r.u128()?;
    let opt_hash = |r: &mut Reader| -> Result<Option<u128>, Error> { Ok(if r.bool()? { Some(r.u128()?) } else { None }) };
    let root_signature = opt_hash(&mut r)?;
    let local_root_signature = opt_hash(&mut r)?;
    Ok(ManifestEntry {
        kind: ManifestKind::Direct3D,
        key,
        dxil_hash,
        root_signature,
        local_root_signature,
        entry_point: r.opt_string()?,
        expected_stage: r.opt_u32()?.map(ShaderStage::from_raw),
        options: wire::get_options(&mut r)?,
    })
}

/// Parses `records.aw2m` bytes; stops at the first torn/corrupt record.
fn parse_records(b: &[u8]) -> (Vec<ManifestEntry>, bool) {
    let mut out = Vec::new();
    for (_, payload) in inventory::frames(b) {
        match payload.and_then(decode_entry) {
            Ok(e) => out.push(e),
            Err(_) => return (out, false),
        }
    }
    (out, true)
}

/// Appends compile requests to a manifest directory. Thread-safe; requests already recorded
/// (in this or an earlier run) are skipped after an in-memory lookup.
pub struct ManifestWriter {
    dir: PathBuf,
    file: Mutex<File>,
    seen: RwLock<HashSet<u128>>,
    stored_dxil: Mutex<HashSet<u128>>,
    stored_rs: Mutex<HashSet<u128>>,
}

impl ManifestWriter {
    /// Opens (creating if needed) the manifest at `dir`.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, Error> {
        Self::open_with_fallbacks(dir, Vec::new())
    }

    /// Opens the writable manifest at `dir`, pre-seeding its deduplication set (`seen`) with
    /// request keys already present in read-only `fallback_dirs` (e.g. a bundled `.app` shader
    /// manifest). Avoids rewriting already-bundled DXIL/RTS0 blobs on warm launches while keeping
    /// `dir` self-contained for any newly encountered shaders.
    pub fn open_with_fallbacks(
        dir: impl Into<PathBuf>,
        fallback_dirs: Vec<PathBuf>,
    ) -> Result<Self, Error> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir).map_err(|e| io(&dir, e))?;
        let path = dir.join(RECORDS);
        let existing = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(io(&path, e)),
        };
        let (entries, clean) = parse_records(&existing);
        if !clean {
            log::warn!(target: "shaders", "{}: ignoring torn/corrupt tail after {} records", path.display(), entries.len());
        }
        let file = OpenOptions::new().create(true).append(true).open(&path).map_err(|e| io(&path, e))?;
        let mut seen = HashSet::with_capacity(entries.len());
        let mut stored_dxil = HashSet::new();
        let mut stored_rs = HashSet::new();
        for e in &entries {
            seen.insert(e.key);
            if e.kind == ManifestKind::Direct3D {
                stored_dxil.insert(e.dxil_hash);
            }
            if let Some(h) = e.root_signature {
                stored_rs.insert(h);
            }
            if let Some(h) = e.local_root_signature {
                stored_rs.insert(h);
            }
        }
        for fb in fallback_dirs {
            if fb == dir {
                continue;
            }
            if let Ok(m) = Manifest::load(&fb) {
                seen.reserve(m.entries.len());
                for e in &m.entries {
                    seen.insert(e.key);
                }
            }
        }
        Ok(Self {
            dir,
            file: Mutex::new(file),
            seen: RwLock::new(seen),
            stored_dxil: Mutex::new(stored_dxil),
            stored_rs: Mutex::new(stored_rs),
        })
    }

    /// `PORT_SHADER_MANIFEST` / `AW2_SHADER_MANIFEST` = directory, or `off`/`0`/empty to disable.
    /// Default: `<cache root>/manifest` when the disk cache is enabled (see
    /// [`CacheConfig::from_env`](crate::CacheConfig::from_env)).
    pub fn from_env() -> Option<Self> {
        if crate::precompiled::active().is_some() {
            return None;
        }
        let dir = match std::env::var_os("PORT_SHADER_MANIFEST")
            .or_else(|| std::env::var_os("AW2_SHADER_MANIFEST"))
        {
            Some(v) if v.is_empty() || v == "0" || v == "off" => return None,
            Some(v) => PathBuf::from(v),
            None => crate::CacheConfig::from_env().disk_dir?.join("manifest"),
        };
        match Self::open_with_fallbacks(&dir, Manifest::discover_fallback_dirs()) {
            Ok(m) => Some(m),
            Err(e) => {
                log::warn!(target: "shaders", "shader manifest disabled: {e}");
                None
            }
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Share the live writer with APIs that can record without opening any
    /// converter, offline compiler or helper.
    pub fn global() -> Option<Arc<Self>> {
        static WRITER: OnceLock<Option<Arc<ManifestWriter>>> = OnceLock::new();
        WRITER.get_or_init(|| Self::from_env().map(Arc::new)).clone()
    }

    /// Number of distinct requests recorded (including earlier runs).
    pub fn len(&self) -> usize {
        self.seen.read().unwrap().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Records `req`. Returns `Ok(true)` if it was new.
    pub fn record(&self, req: &CompileRequest) -> Result<bool, Error> {
        let dxil_hash = hash128(req.dxil);
        let fp64_lower = crate::bitcode::needs_fp64_lowering_for_hash(dxil_hash, req.dxil);
        self.record_with_dxil_hash(req, dxil_hash, fp64_lower)
    }

    /// Like [`Self::record`], reusing a precomputed `dxil_hash` and `fp64_lower` flag to avoid
    /// hashing DXIL or walking LLVM bitcode twice on the hot compile path.
    pub fn record_with_dxil_hash(
        &self,
        req: &CompileRequest,
        dxil_hash: u128,
        fp64_lower: bool,
    ) -> Result<bool, Error> {
        let key = req.cache_key_with_dxil_hash(dxil_hash, fp64_lower, "");
        if self.seen.read().unwrap().contains(&key) {
            return Ok(false);
        }
        if !self.stored_dxil.lock().unwrap().contains(&dxil_hash) {
            write_once(&dxil_path(&self.dir, dxil_hash), req.dxil)?;
            self.stored_dxil.lock().unwrap().insert(dxil_hash);
        }
        let store_rs = |rs: Option<&RootSignature>| -> Result<Option<u128>, Error> {
            let Some(rs) = rs else { return Ok(None) };
            let h = rs.hash();
            if !self.stored_rs.lock().unwrap().contains(&h) {
                write_once(&rs_path(&self.dir, h), &rs.desc().to_rts0())?;
                self.stored_rs.lock().unwrap().insert(h);
            }
            Ok(Some(h))
        };
        let entry = ManifestEntry {
            kind: ManifestKind::Direct3D,
            key,
            dxil_hash,
            root_signature: store_rs(req.root_signature)?,
            local_root_signature: store_rs(req.local_root_signature)?,
            entry_point: req.entry_point.map(str::to_string),
            expected_stage: req.expected_stage,
            options: req.options.clone(),
        };
        self.append_entry(&entry)
    }

    fn append_entry(&self, entry: &ManifestEntry) -> Result<bool, Error> {
        let payload = encode_entry(entry);
        let mut rec = Vec::with_capacity(payload.len() + 12);
        rec.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        rec.extend_from_slice(&payload);
        rec.extend_from_slice(&xxh64(&payload, 0).to_le_bytes());
        let mut seen = self.seen.write().unwrap();
        if seen.contains(&entry.key) {
            return Ok(false);
        }
        // One write per record on an O_APPEND file, so concurrent writers don't interleave.
        self.file.lock().unwrap().write_all(&rec).map_err(|e| io(&self.dir.join(RECORDS), e))?;
        seen.insert(entry.key);
        Ok(true)
    }
}

/// A loaded manifest (for replay).
pub struct Manifest {
    dir: PathBuf,
    pub entries: Vec<ManifestEntry>,
}

impl Manifest {
    /// Discovers read-only bundled/fallback Tier-1 shader manifest directories
    /// (`PORT_SHADER_MANIFEST_FALLBACK`, `<PORT_SHADER_CACHE_FALLBACK>/manifest`, and app-bundle
    /// `Resources/ShaderCache/manifest`).
    pub fn discover_fallback_dirs() -> Vec<PathBuf> {
        if let Some(bundle) = crate::precompiled::active() {
            return bundle.standalone_manifest().into_iter().collect();
        }
        let mut out = Vec::new();
        let mut push_if_valid = |d: PathBuf| {
            if d.join(RECORDS).is_file() && !out.contains(&d) {
                out.push(d);
            }
        };
        if let Some(v) = std::env::var_os("PORT_SHADER_MANIFEST_FALLBACK").filter(|v| !v.is_empty()) {
            push_if_valid(PathBuf::from(v));
        }
        if let Some(v) = std::env::var_os("PORT_SHADER_CACHE_FALLBACK").filter(|v| !v.is_empty()) {
            let disabled = v.to_str().is_some_and(|s| {
                let t = s.trim();
                t == "0" || t.eq_ignore_ascii_case("off") || t.eq_ignore_ascii_case("none")
            });
            if disabled {
                return out;
            }
            push_if_valid(PathBuf::from(v).join("manifest"));
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                push_if_valid(parent.join("ShaderCache/manifest"));
                push_if_valid(parent.join("../Resources/ShaderCache/manifest"));
            }
        }
        out
    }

    /// Discovers existing manifest directories in priority order: writable user manifest
    /// (`PORT_SHADER_MANIFEST` / `AW2_SHADER_MANIFEST` / `<shader cache>/manifest` +
    /// per-game `<shader cache>/manifests/<id>`) plus any read-only bundled fallback
    /// (`PORT_SHADER_MANIFEST_FALLBACK` / `Contents/Resources/ShaderCache/manifest`).
    pub fn discover_dirs() -> Vec<PathBuf> {
        // Sealed activation disables recording. Its read-only capture remains
        // authoritative even if a caller changes the development overrides.
        if let Some(bundle) = crate::precompiled::active() {
            return bundle.standalone_manifest().into_iter().collect();
        }
        let mut out = Vec::new();
        let mut push_if_valid = |d: PathBuf| {
            if d.join(RECORDS).is_file() && !out.contains(&d) {
                out.push(d);
            }
        };
        match std::env::var_os("PORT_SHADER_MANIFEST")
            .or_else(|| std::env::var_os("AW2_SHADER_MANIFEST"))
        {
            Some(v) if v.is_empty() || v == "0" || v.eq_ignore_ascii_case("off") => {
                return out;
            }
            Some(v) => push_if_valid(PathBuf::from(v)),
            None => {
                if let Some(d) = crate::CacheConfig::from_env().disk_dir {
                    push_if_valid(d.join("manifest"));
                    if let Ok(rd) = std::fs::read_dir(d.join("manifests")) {
                        let mut subs: Vec<PathBuf> = rd
                            .flatten()
                            .map(|e| e.path())
                            .filter(|p| p.is_dir())
                            .collect();
                        subs.sort();
                        for sub in subs {
                            push_if_valid(sub);
                        }
                    }
                }
            }
        }
        for fb in Self::discover_fallback_dirs() {
            push_if_valid(fb);
        }
        out
    }

    /// Re-record original requests with one changed target, using the same
    /// root canonicalization and converter-independent key as live recording.
    pub fn retarget(&self, dst: &Path, family: crate::GpuFamily) -> Result<usize, Error> {
        let writer = ManifestWriter::open(dst)?;
        for e in &self.entries {
            let bytes = self.input(e)?;
            if e.kind != ManifestKind::Direct3D {
                writer.record_portable(e, &bytes)?;
                continue;
            }
            let root = |h| self.root_signature_blob(h).and_then(|b|
                crate::RootSignatureDesc::from_blob(&b).map(RootSignature::new_deferred));
            let global = e.root_signature.map(root).transpose()?;
            let local = e.local_root_signature.map(root).transpose()?;
            let mut options = e.options.clone();
            let mut req = CompileRequest {
                dxil: &bytes, entry_point: e.entry_point.as_deref(),
                expected_stage: e.expected_stage, root_signature: global.as_deref(),
                local_root_signature: local.as_deref(), options: &e.options,
            };
            if req.manifest_key_version(e.key).is_none() {
                return Err(Error::Io(format!("invalid original shader key {:032x}", e.key)));
            }
            options.min_gpu_family = family;
            req.options = &options;
            writer.record(&req)?;
        }
        Ok(writer.len())
    }

    /// Merge and deduplicate Tier-1 requests into `dst_dir`. Resolve each
    /// referenced stage input and optional root signature across the source
    /// directories. Fail if no valid copy exists. Write `records.aw2m` atomically.
    /// Returns `(entries_written, blobs_copied)`.
    pub fn export_portable(src_dirs: &[PathBuf], dst_dir: &Path) -> Result<(usize, usize), Error> {
        let mut manifests = Vec::with_capacity(src_dirs.len());
        for dir in src_dirs {
            manifests.push(Self::load(dir)?);
        }
        std::fs::create_dir_all(dst_dir).map_err(|e| io(dst_dir, e))?;
        let mut seen_keys = HashSet::new();
        let mut copied_inputs = HashSet::new();
        let mut copied_rs = HashSet::new();
        let mut records_buf = Vec::new();
        let mut entries_written = 0usize;
        let mut blobs_copied = 0usize;

        for m in &manifests {
            for e in &m.entries {
                if seen_keys.contains(&e.key) {
                    continue;
                }
                let rel = e.input_path();
                let input_bytes = if copied_inputs.contains(&rel) {
                    None
                } else {
                    let resolved = m.input(e).ok().or_else(|| {
                        manifests.iter().find_map(|other| {
                            (!std::ptr::eq(other, m))
                                .then(|| other.input(e).ok())
                                .flatten()
                        })
                    });
                    let Some(bytes) = resolved else {
                        return Err(Error::Io(format!(
                            "{}: Tier-1 shader entry {:032x} references missing or corrupt {} blob {:032x}",
                            m.dir.display(),
                            e.key,
                            if e.kind == ManifestKind::Direct3D { "DXIL" } else { "input" },
                            e.dxil_hash
                        )));
                    };
                    Some(bytes)
                };
                let resolve_rs = |h: u128| -> Result<Vec<u8>, Error> {
                    m.root_signature_blob(h)
                        .ok()
                        .or_else(|| {
                            manifests.iter().find_map(|other| {
                                (!std::ptr::eq(other, m))
                                    .then(|| other.root_signature_blob(h).ok())
                                    .flatten()
                            })
                        })
                        .ok_or_else(|| {
                            Error::Io(format!(
                                "{}: Tier-1 shader entry {:032x} references missing root signature blob {:032x}",
                                m.dir.display(),
                                e.key,
                                h
                            ))
                        })
                };
                let rs_bytes = match e.root_signature {
                    Some(h) if !copied_rs.contains(&h) => Some((h, resolve_rs(h)?)),
                    _ => None,
                };
                let lrs_bytes = match e.local_root_signature {
                    Some(h)
                        if !copied_rs.contains(&h)
                            && rs_bytes.as_ref().is_none_or(|(rh, _)| *rh != h) =>
                    {
                        Some((h, resolve_rs(h)?))
                    }
                    _ => None,
                };
                if let Some(input_bytes) = input_bytes {
                    let dst_p = dst_dir.join(&rel);
                    let valid_existing = std::fs::read(&dst_p)
                        .ok()
                        .is_some_and(|b| hash128(&b) == e.dxil_hash);
                    if !valid_existing {
                        crate::cache::write_atomic(&dst_p, &input_bytes)
                            .map_err(|err| io(&dst_p, err))?;
                    }
                    copied_inputs.insert(rel);
                    blobs_copied += 1;
                }
                if let Some((h, b)) = rs_bytes {
                    let dst_p = rs_path(dst_dir, h);
                    if std::fs::read(&dst_p).ok().as_deref() != Some(b.as_slice()) {
                        crate::cache::write_atomic(&dst_p, &b).map_err(|err| io(&dst_p, err))?;
                    }
                    copied_rs.insert(h);
                    blobs_copied += 1;
                }
                if let Some((h, b)) = lrs_bytes {
                    let dst_p = rs_path(dst_dir, h);
                    if std::fs::read(&dst_p).ok().as_deref() != Some(b.as_slice()) {
                        crate::cache::write_atomic(&dst_p, &b).map_err(|err| io(&dst_p, err))?;
                    }
                    copied_rs.insert(h);
                    blobs_copied += 1;
                }
                let payload = encode_entry(e);
                records_buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                records_buf.extend_from_slice(&payload);
                records_buf.extend_from_slice(&xxh64(&payload, 0).to_le_bytes());
                seen_keys.insert(e.key);
                entries_written += 1;
            }
        }

        let dst_records = dst_dir.join(RECORDS);
        crate::cache::write_atomic(&dst_records, &records_buf).map_err(|e| io(&dst_records, e))?;
        Ok((entries_written, blobs_copied))
    }

    pub fn load(dir: impl Into<PathBuf>) -> Result<Self, Error> {
        Self::read(dir.into(), false)
    }

    /// A release export must never silently discard an incomplete final request.
    pub fn load_strict(dir: impl Into<PathBuf>) -> Result<Self, Error> {
        Self::read(dir.into(), true)
    }

    fn records(dir: &Path) -> Result<Vec<u8>, Error> {
        crate::pso_manifest::read_regular_file_nofollow(dir, Path::new(RECORDS))
            .map_err(|e| io(&dir.join(RECORDS), e))
    }

    /// Bind the strict parse to the bytes subsequently checked in a sealed inventory.
    pub(crate) fn load_strict_with_hash(dir: &Path) -> Result<(Self, u128), Error> {
        let b = Self::records(dir)?;
        Ok((Self::decode(dir.into(), &b, true)?, hash128(&b)))
    }

    fn read(dir: PathBuf, strict: bool) -> Result<Self, Error> {
        let b = Self::records(&dir)?;
        Self::decode(dir, &b, strict)
    }

    fn decode(dir: PathBuf, b: &[u8], strict: bool) -> Result<Self, Error> {
        let path = dir.join(RECORDS);
        let (entries, clean) = parse_records(b);
        if !clean {
            if strict {
                return Err(Error::Io(format!(
                    "{}: torn or corrupt shader manifest",
                    path.display()
                )));
            }
            log::warn!(target: "shaders", "{}: ignoring torn/corrupt tail after {} records", path.display(), entries.len());
        }
        Ok(Self { dir, entries })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The DXIL container of `e` (refusing symlinks/non-regular files and verified against its hash).
    pub fn dxil(&self, e: &ManifestEntry) -> Result<Vec<u8>, Error> {
        if e.kind != ManifestKind::Direct3D {
            return Err(Error::InvalidInput("expected a DXBC/DXIL manifest entry".into()));
        }
        self.input(e)
    }

    /// Verified original input for any supported request type.
    pub fn input(&self, e: &ManifestEntry) -> Result<Vec<u8>, Error> {
        let rel = e.input_path();
        let p = self.dir.join(&rel);
        let b = crate::pso_manifest::read_regular_file_nofollow(&self.dir, &rel)
            .map_err(|err| io(&p, err))?;
        if hash128(&b) != e.dxil_hash {
            return Err(Error::Io(format!("{}: content hash mismatch", p.display())));
        }
        Ok(b)
    }

    /// Canonical RTS0 bytes of a recorded root signature (refusing symlinks/non-regular files and
    /// verifying that the decoded RTS0 canonical hash matches `hash`).
    pub fn root_signature_blob(&self, hash: u128) -> Result<Vec<u8>, Error> {
        let rel = rs_path(Path::new(""), hash);
        let p = self.dir.join(&rel);
        let b = crate::pso_manifest::read_regular_file_nofollow(&self.dir, &rel)
            .map_err(|err| io(&p, err))?;
        let desc = crate::root_signature::RootSignatureDesc::from_blob(&b)
            .map_err(|err| Error::Io(format!("{}: invalid RTS0 blob: {err}", p.display())))?;
        if desc.canonical_hash() != hash {
            return Err(Error::Io(format!(
                "{}: root signature canonical hash mismatch",
                p.display()
            )));
        }
        Ok(desc.to_rts0())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiler::{CompileOptions, CompileRequest};
    use crate::root_signature::{RootSignatureDesc, RootSignatureVersion};

    #[test]
    fn strict_export_rejects_a_torn_capture_that_development_can_resume() {
        let dir = std::env::temp_dir().join(format!("dxil_manifest_strict_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(RECORDS), [0x42]).unwrap();
        assert!(Manifest::load(&dir).unwrap().entries.is_empty());
        assert!(Manifest::load_strict(&dir).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn fallback_manifest_dedupes_writes_while_new_entries_stay_self_contained() {
        let root = std::env::temp_dir().join(format!(
            "dxil_manifest_fallback_dedupe_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let fallback_dir = root.join("fallback");
        let writable_dir = root.join("writable");

        let rs = RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: vec![],
            static_samplers: vec![],
            flags: 0,
        });
        let bundled_dxil = b"DXBC-bundled-shader";
        let new_dxil = b"DXBC-new-shader";

        let opts = CompileOptions::default();
        {
            let fb = ManifestWriter::open(&fallback_dir).unwrap();
            let req = CompileRequest::new(bundled_dxil, Some(&rs), &opts);
            assert!(fb.record(&req).unwrap());
        }

        {
            let w = ManifestWriter::open_with_fallbacks(&writable_dir, vec![fallback_dir.clone()])
                .unwrap();
            let req_bundled = CompileRequest::new(bundled_dxil, Some(&rs), &opts);
            assert!(
                !w.record(&req_bundled).unwrap(),
                "already-bundled shader must dedupe without disk writes"
            );
            assert!(
                !writable_dir.join("dxil").exists(),
                "warm bundled hit must not write duplicate dxil blobs"
            );

            let req_new = CompileRequest::new(new_dxil, Some(&rs), &opts);
            assert!(w.record(&req_new).unwrap(), "new shader must be recorded");
        }

        let loaded = Manifest::load(&writable_dir).unwrap();
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.dxil(&loaded.entries[0]).unwrap(), new_dxil);
        let rs_h = loaded.entries[0].root_signature.unwrap();
        assert!(!loaded.root_signature_blob(rs_h).unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn export_portable_recovers_cross_manifest_and_errors_on_missing_or_corrupt_blobs() {
        let root = std::env::temp_dir().join(format!(
            "dxil_manifest_export_strict_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let src1 = root.join("src1");
        let src2 = root.join("src2");
        let dst = root.join("dst");

        let rs = RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: vec![],
            static_samplers: vec![],
            flags: 0,
        });
        let dxil_bytes = b"DXBC-rt-visible-fn";
        let dxil_h = hash128(dxil_bytes);
        let rs_h = rs.hash();
        let opts = CompileOptions::default();

        {
            let w1 = ManifestWriter::open(&src1).unwrap();
            let req = CompileRequest::new(dxil_bytes, Some(&rs), &opts);
            assert!(w1.record(&req).unwrap());
        }
        {
            let w2 = ManifestWriter::open(&src2).unwrap();
            let req = CompileRequest::new(dxil_bytes, Some(&rs), &opts);
            assert!(w2.record(&req).unwrap());
        }

        // 1. Corrupt DXIL in src1 alone must fail export instead of silently dropping the entry.
        std::fs::write(dxil_path(&src1, dxil_h), b"CORRUPT").unwrap();
        let err = Manifest::export_portable(std::slice::from_ref(&src1), &dst)
            .expect_err("corrupt DXIL must fail Tier-1 export");
        assert!(format!("{err}").contains("missing or corrupt DXIL"));
        assert!(!dst.join(RECORDS).exists());

        // 2. Missing RS blob in src2 alone must also fail export.
        let src_missing_rs = root.join("src_missing_rs");
        {
            let w = ManifestWriter::open(&src_missing_rs).unwrap();
            let req = CompileRequest::new(dxil_bytes, Some(&rs), &opts);
            assert!(w.record(&req).unwrap());
        }
        std::fs::remove_file(rs_path(&src_missing_rs, rs_h)).unwrap();
        let err = Manifest::export_portable(std::slice::from_ref(&src_missing_rs), &dst)
            .expect_err("missing RS blob must fail Tier-1 export");
        assert!(format!("{err}").contains("missing root signature"));

        // 3. Merging [src1 (corrupt DXIL), src2 (valid DXIL)] recovers cross-manifest and replaces
        //    any corrupt blob already sitting in dst.
        let dst_dxil = dxil_path(&dst, dxil_h);
        std::fs::create_dir_all(dst_dxil.parent().unwrap()).unwrap();
        std::fs::write(&dst_dxil, b"CORRUPT_DST").unwrap();

        let (entries, blobs) = Manifest::export_portable(&[src1, src2], &dst).unwrap();
        assert_eq!(entries, 1);
        assert_eq!(blobs, 2);
        let exported = Manifest::load(&dst).unwrap();
        assert_eq!(exported.entries.len(), 1);
        assert_eq!(exported.dxil(&exported.entries[0]).unwrap(), dxil_bytes);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn export_portable_rejects_symlinked_and_forged_root_signature_blobs() {
        use std::os::unix::fs::symlink;

        let root = std::env::temp_dir().join(format!(
            "dxil_manifest_security_symlink_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let src = root.join("src");
        let dst = root.join("dst");
        let outside = root.join("outside_secret.txt");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&outside, b"SENSITIVE_HOST_FILE_CONTENTS").unwrap();

        let rs = RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: vec![],
            static_samplers: vec![],
            flags: 0,
        });
        let other_rs = RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: vec![],
            static_samplers: vec![],
            flags: crate::root_signature::flags::ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
        });
        let dxil_bytes = b"DXBC-sec-test-shader";
        let dxil_h = hash128(dxil_bytes);
        let rs_h = rs.hash();
        let opts = CompileOptions::default();

        {
            let w = ManifestWriter::open(&src).unwrap();
            let req = CompileRequest::new(dxil_bytes, Some(&rs), &opts);
            assert!(w.record(&req).unwrap());
        }
        let rs_file = rs_path(&src, rs_h);
        let valid_rs_bytes = std::fs::read(&rs_file).unwrap();

        // 1. Symlinked leaf rs/<hash>.rts0 pointing outside the manifest must be rejected.
        std::fs::remove_file(&rs_file).unwrap();
        symlink(&outside, &rs_file).unwrap();
        assert!(Manifest::load(&src).unwrap().root_signature_blob(rs_h).is_err());
        assert!(Manifest::export_portable(std::slice::from_ref(&src), &dst).is_err());
        assert!(!rs_path(&dst, rs_h).exists());

        // 2. Non-RTS0 regular file or valid RTS0 with mismatched hash must be rejected.
        std::fs::remove_file(&rs_file).unwrap();
        std::fs::write(&rs_file, b"NOT_AN_RTS0_BLOB").unwrap();
        assert!(Manifest::export_portable(std::slice::from_ref(&src), &dst).is_err());
        std::fs::write(&rs_file, other_rs.desc().to_rts0()).unwrap();
        assert!(Manifest::export_portable(std::slice::from_ref(&src), &dst).is_err());

        // 3. Symlinked intermediate `rs/` directory must be rejected even if target bytes are valid.
        let ext_rs_dir = root.join("ext_rs_dir");
        std::fs::create_dir_all(&ext_rs_dir).unwrap();
        std::fs::write(ext_rs_dir.join(format!("{rs_h:032x}.rts0")), &valid_rs_bytes).unwrap();
        std::fs::remove_dir_all(src.join("rs")).unwrap();
        symlink(&ext_rs_dir, src.join("rs")).unwrap();
        assert!(Manifest::export_portable(std::slice::from_ref(&src), &dst).is_err());

        // 4. Restore valid `rs/`, then symlink `dxil/<xx>/<hash>.dxil` -> must be rejected too.
        std::fs::remove_file(src.join("rs")).unwrap();
        std::fs::create_dir_all(src.join("rs")).unwrap();
        std::fs::write(&rs_file, &valid_rs_bytes).unwrap();
        let ext_dxil = root.join("ext_valid.dxil");
        std::fs::write(&ext_dxil, dxil_bytes).unwrap();
        let dxil_file = dxil_path(&src, dxil_h);
        std::fs::remove_file(&dxil_file).unwrap();
        symlink(&ext_dxil, &dxil_file).unwrap();
        assert!(Manifest::export_portable(std::slice::from_ref(&src), &dst).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }
}
