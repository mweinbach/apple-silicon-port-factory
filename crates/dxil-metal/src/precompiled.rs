//! Signed shader inventories shared by the packagers, verifiers and runner.
//! v1 retains the original MSC format. v2 binds one exact compiler namespace
//! and target to the producer decoded from each persisted shader, including
//! synthesized entries which have no standalone request in the capture.

mod keys;
mod ray;
mod requests;

pub use keys::{LibraryIdentity, RequestKey, StandaloneKeys};

use crate::{
    cache::{decode_entry, write_atomic},
    compiler::DEFAULT_MIN_MACOS,
    dxbc::{self, Container},
    hash::hash128,
    pso_manifest::{blob_path, read_regular_file_nofollow, PortablePsoManifest, PsoRecipe},
    CompilerPolicy, ShaderProducer,
};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub const INDEX: &str = "precompiled.tsv";
pub const RECIPES: &str = "pso/pso_manifest";
pub const NATIVE_ARCHIVE: &str = "pipelines.metallib";
pub fn archive_name(part: usize) -> String {
    if part == 0 {
        NATIVE_ARCHIVE.into()
    } else {
        format!("pipelines-{part:04}.metallib")
    }
}

pub fn utility_library(rtz: bool) -> &'static str {
    if rtz {
        "utilities-rtz.metallib"
    } else {
        "utilities.metallib"
    }
}
const V1: &str = "port-precompiled-v1";
const V2: &str = "port-precompiled-v2";

pub use crate::spirv_metal::ApplePlatform as Platform;

impl Platform {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MacOS => "macos",
            Self::Ios => "ios",
            Self::IosSimulator => "ios-simulator",
        }
    }

    // Xcode's 64-bit executable MTLB header, as reported by
    // metal-objdump --metallib --private-headers. Reject unknown encodings.
    fn check_library(self, bytes: &[u8], minimum: [u16; 3], rel: &str) -> io::Result<()> {
        let tag = match self {
            Self::MacOS => 0x81,
            Self::Ios => 0x82,
            Self::IosSimulator => 0x87,
        };
        if bytes.len() < 88
            || !bytes.starts_with(b"MTLB")
            || bytes[10] != 0
            || bytes[11] != tag
            || u64::from_le_bytes(bytes[16..24].try_into().unwrap()) != bytes.len() as u64
        {
            return Err(invalid(format!(
                "{rel}: expected a complete {} Metal library. Recompile for this target",
                self.as_str()
            )));
        }
        // Bounds-check the function table, metadata and AIR sections before
        // forwarding the library to Metal. Full loadability needs the target.
        for (i, section) in bytes[24..88].chunks_exact(16).enumerate() {
            let off = u64::from_le_bytes(section[..8].try_into().unwrap());
            let size = u64::from_le_bytes(section[8..].try_into().unwrap());
            if (matches!(i, 0 | 3) && size == 0)
                || (size > 0 && off < 88)
                || off
                    .checked_add(size)
                    .is_none_or(|end| end > bytes.len() as u64)
            {
                return Err(invalid(format!(
                    "{rel}: missing or invalid Metal library section {i}"
                )));
            }
        }
        let required = [
            u16::from_le_bytes([bytes[12], bytes[13]]),
            u16::from_le_bytes([bytes[14], bytes[15]]),
            0,
        ];
        if required[0] == 0 || required > minimum {
            return Err(invalid(format!(
                "{rel}: Metal library OS requirement {required:?} is incompatible with {minimum:?}"
            )));
        }
        Ok(())
    }
}

/// Accept either the CLI's major.minor or the launcher's major.minor.patch.
pub fn os_version(value: &str) -> io::Result<[u16; 3]> {
    let mut version = [0; 3];
    for (i, s) in value.split('.').enumerate() {
        if i >= 3 || s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid("invalid precompiled deployment target"));
        }
        version[i] = s
            .parse()
            .map_err(|_| invalid("invalid deployment version"))?;
    }
    if version[0] == 0 {
        return Err(invalid("invalid deployment version"));
    }
    Ok(version)
}

/// Only the original, filename-safe MSC names and complete pf2 names can ship.
pub fn namespace_policy(namespace: &str) -> Option<CompilerPolicy> {
    if namespace.starts_with("ir")
        && namespace
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
    {
        Some(CompilerPolicy::Msc)
    } else {
        CompilerPolicy::from_namespace(namespace)
    }
}

#[derive(Debug, Clone)]
pub struct Bundle {
    pub root: PathBuf,
    pub namespace: String,
    /// Zero only for iOS packages containing exclusively family-independent
    /// SM1–3 and OpenGL keys. Direct3D container requests include the family.
    pub gpu_family: u32,
    pub moltenvk: bool,
    pub requests: usize,
    pub recipes: usize,
}

/// Counts describe persisted libraries (including stage-in), not requests or
/// dispatches. Historical untagged MSC entries remain explicitly unrecorded.
#[derive(Debug)]
pub struct VerifiedBundle {
    pub bundle: Bundle,
    pub minimum_os: String,
    pub producers: BTreeMap<&'static str, usize>,
    pub inventory_hash: u128,
}

static ACTIVE: OnceLock<Bundle> = OnceLock::new();

pub fn active() -> Option<&'static Bundle> {
    ACTIVE.get()
}

/// A Vulkan-only app also forbids source conversion. It has no Direct3D
/// namespace, utility library or pipeline manifest to return from active().
pub fn sealed() -> bool {
    active().is_some() || crate::vulkan_bundle::active().is_some()
}

pub fn legacy_path(root: &Path, dxbc: &[u8]) -> PathBuf {
    root.join("fxc")
        .join(format!("{:032x}.dxil", hash128(dxbc)))
}

/// Only Direct3D container captures can need a DXILConv reflection sidecar.
pub fn uses_dxbc_inputs(recipe: &PsoRecipe) -> bool {
    !matches!(
        recipe,
        PsoRecipe::Sm13 { .. } | PsoRecipe::OpenGl { .. } | PsoRecipe::Vulkan { .. }
    )
}

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

fn read(file: &Path) -> io::Result<Vec<u8>> {
    fs::read(file).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", file.display())))
}

fn files(root: &Path, dir: &Path, out: &mut BTreeMap<String, PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let file = entry.path();
        let name = entry.file_name();
        let ty = entry.file_type()?;
        if ty.is_dir() {
            files(root, &file, out)?;
        } else if !ty.is_file() {
            return Err(invalid(format!(
                "expected regular shader resource {}",
                file.display()
            )));
        } else if name != ".DS_Store" {
            // Finder writes AppleDouble sidecars on some removable volumes.
            // A prefix alone must not hide a real, unrecorded library or archive.
            if name.as_encoded_bytes().starts_with(b"._") {
                let mut magic = [0; 4];
                if fs::File::open(&file)?.read_exact(&mut magic).is_ok() && magic == [0, 5, 0x16, 7]
                {
                    continue;
                }
            }
            let rel = file
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .ok_or_else(|| invalid("non-UTF8 shader path"))?;
            if rel != INDEX {
                out.insert(rel.to_owned(), file);
            }
        }
    }
    Ok(())
}

fn hex_key(s: &str) -> Option<u128> {
    (s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
    .then(|| u128::from_str_radix(s, 16).ok())
    .flatten()
}

/// Validate the big-endian universal Metal container before asking the driver
/// to open it. Metal may crash on truncated archives. Only read the slice table.
pub(crate) fn check_archive_file(file: &Path) -> io::Result<()> {
    let bad = |why: &str| invalid(format!("{}: not an MTL4 archive ({why})", file.display()));
    let mut input = fs::File::open(file)?;
    let len = input.metadata()?.len();
    let mut header = [0; 8];
    input.read_exact(&mut header).map_err(|_| bad("header"))?;
    let be = |b: &[u8]| u32::from_be_bytes(b.try_into().unwrap()) as u64;
    if be(&header[..4]) != 0xcbfe_babe {
        return Err(bad("magic"));
    }
    let n = be(&header[4..]);
    if !(1..=64).contains(&n) {
        return Err(bad("arch count"));
    }
    for _ in 0..n {
        let mut entry = [0; 20];
        input
            .read_exact(&mut entry)
            .map_err(|_| bad("arch table"))?;
        let (off, size) = (be(&entry[8..12]), be(&entry[12..16]));
        if off < 8 + 20 * n || size == 0 || off + size > len {
            return Err(bad("truncated or invalid slice"));
        }
    }
    Ok(())
}

// Family archives can span gigabytes. The v1 index hashes the concatenated
// little-endian hashes of consecutive 1 MiB chunks for this file only.
fn archive_digest(file: &Path) -> io::Result<(u128, u64)> {
    check_archive_file(file)?;
    let mut input = fs::File::open(file)?;
    let size = input.metadata()?.len();
    let mut left = size;
    let mut buf = vec![0; 1 << 20];
    let mut hashes = Vec::new();
    while left > 0 {
        let n = left.min(buf.len() as u64) as usize;
        input.read_exact(&mut buf[..n])?;
        hashes.extend_from_slice(&hash128(&buf[..n]).to_le_bytes());
        left -= n as u64;
    }
    Ok((hash128(&hashes), size))
}

impl Bundle {
    /// Older portable bundles generated the runtime's utility library on demand.
    pub fn utility_path(&self) -> Option<PathBuf> {
        [false, true]
            .into_iter()
            .map(|rtz| self.root.join(utility_library(rtz)))
            .find(|file| file.is_file())
    }

    /// The signed inventory accepts only consecutive parts, so a missing part
    /// cannot silently shorten the list loaded by the runtime.
    pub fn native_archives(&self) -> impl Iterator<Item = PathBuf> + '_ {
        (0..)
            .map(|i| self.root.join(archive_name(i)))
            .take_while(|p| p.is_file())
    }

    /// Valid for a verified bundle. Sealing and reading reject unknown names.
    pub fn policy(&self) -> CompilerPolicy {
        CompilerPolicy::from_namespace(&self.namespace).unwrap_or(CompilerPolicy::Msc)
    }

    /// v1 stored the build count only. v2 retains every standalone request
    /// for read-only discovery and strict replay, including unattached stages.
    pub fn standalone_manifest(&self) -> Option<PathBuf> {
        (self.requests != 0 && self.policy() != CompilerPolicy::Msc)
            .then(|| self.root.join("manifest"))
    }

    pub fn standalone_requests(&self) -> usize {
        self.standalone_manifest().map_or(0, |_| self.requests)
    }

    fn inventory(
        &self,
        platform: Platform,
        minimum_os: &str,
        mut keys: Option<&mut StandaloneKeys>,
    ) -> io::Result<(String, BTreeMap<&'static str, usize>)> {
        use std::fmt::Write;
        let policy = namespace_policy(&self.namespace).ok_or_else(|| {
            invalid(format!(
                "invalid precompiled namespace {:?}",
                self.namespace
            ))
        })?;
        let mac = platform == Platform::MacOS;
        let v2 = policy != CompilerPolicy::Msc;
        let minimum = os_version(minimum_os)?;
        if (!(1007..=1009).contains(&self.gpu_family) && (mac || self.gpu_family != 0))
            // A recipe can describe the entire pipeline (including stages
            // that never appear as standalone requests).
            || (mac && (minimum_os != DEFAULT_MIN_MACOS || self.recipes == 0))
            || (!mac
                && (policy != CompilerPolicy::Native
                    || self.moltenvk
                    || (self.requests == 0 && self.recipes == 0)
                    || minimum[0] < 26
                    || minimum[2] != 0))
        {
            return Err(invalid(
                "invalid precompiled shader profile for this platform",
            ));
        }
        let resources = self
            .root
            .parent()
            .ok_or_else(|| invalid("missing bundle resources"))?;
        let game = hash128(&read_regular_file_nofollow(
            resources,
            Path::new("game.toml"),
        )?);
        let mut index = format!(
            "{}\t{}\t{minimum_os}\t{}\t{}\t{}\t{}\t{game:032x}",
            if v2 { V2 } else { V1 },
            self.namespace,
            self.gpu_family,
            self.moltenvk,
            self.requests,
            self.recipes
        );
        if v2 {
            write!(index, "\t{}\t{}", policy.as_str(), platform.as_str()).unwrap();
        }
        index.push('\n');
        if !fs::symlink_metadata(&self.root)?.file_type().is_dir() {
            return Err(invalid(
                "shader cache must be a directory inside the bundle",
            ));
        }
        for entry in fs::read_dir(&self.root)? {
            let name = entry?.file_name();
            let name = name.to_string_lossy();
            if (name.starts_with("ir") || name.starts_with("pf2-")) && name != self.namespace {
                return Err(invalid(format!("unexpected shader namespace {name:?}")));
            }
        }
        let mut payload = BTreeMap::new();
        files(&self.root, &self.root, &mut payload)?;
        let archives: HashSet<_> = self.native_archives().collect();
        let utilities = [false, true]
            .into_iter()
            .filter(|&rtz| payload.contains_key(utility_library(rtz)))
            .count();
        if (!mac && !archives.is_empty())
            || utilities > 1
            || ((v2 || !archives.is_empty()) && utilities == 0)
        {
            return Err(invalid(
                "unexpected or missing target utility library or pipeline archive",
            ));
        }

        let recipes = self.root.join(RECIPES);
        let mut blobs = HashSet::new();
        let mut direct3d = HashSet::new();
        let mut linked = HashSet::new();
        if self.recipes != 0 {
            let manifest = PortablePsoManifest::load(&recipes).map_err(invalid)?;
            if !manifest.clean_tail || manifest.entries.len() != self.recipes {
                return Err(invalid("incomplete precompiled pipeline manifest"));
            }
            for entry in &manifest.entries {
                if !mac
                    && uses_dxbc_inputs(&entry.recipe)
                    && (self.gpu_family == 0
                        || (self.requests == 0
                            && !matches!(entry.recipe, PsoRecipe::Raytracing { .. })))
                {
                    return Err(invalid(format!(
                        "unsupported iOS pipeline recipe {:032x}",
                        entry.key
                    )));
                }
                // Check the exact link and stage dependencies even without a
                // standalone manifest or a device that can load the library.
                match &entry.recipe {
                    PsoRecipe::Raytracing { state } if v2 => {
                        ray::check(self, &manifest, state, entry.key).map_err(|e| {
                            invalid(format!("DXR recipe {:032x}: {e}", entry.key))
                        })?;
                    }
                    PsoRecipe::Sm13 { state } => {
                        let pair = state
                            .read(&self.root, &self.namespace, |h| manifest.read_blob(h))
                            .map_err(|e| {
                                invalid(format!("SM1–3 recipe {:032x}: {e}", entry.key))
                            })?;
                        linked.extend(pair.iter().map(|s| s.key));
                    }
                    PsoRecipe::OpenGl { state } => {
                        let keys = requests::check_gl_link(self, state).map_err(|e| {
                            invalid(format!("OpenGL recipe {:032x}: {e}", entry.key))
                        })?;
                        linked.extend(keys);
                    }
                    PsoRecipe::Vulkan { state } => {
                        let keys = requests::check_vulkan_link(self, state).map_err(|e| {
                            invalid(format!("Vulkan recipe {:032x}: {e}", entry.key))
                        })?;
                        linked.extend(keys);
                    }
                    _ => {}
                }
                entry.recipe.visit_blob_hashes(|h| {
                    blobs.insert(h);
                    if uses_dxbc_inputs(&entry.recipe) {
                        direct3d.insert(h);
                    }
                });
            }
        }
        let mut producers = BTreeMap::new();
        let mut legacy = HashSet::new();
        let mut requests = requests::Requests::load(self, &mut legacy, keys.as_deref_mut())?;
        let mut reflection = HashSet::new();
        let prefetched: Option<Vec<io::Result<Option<(Vec<u8>, u128)>>>> = if payload.len() >= 16 {
            let files: Vec<&Path> = payload.values().map(PathBuf::as_path).collect();
            let workers = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
                .clamp(2, 8);
            let next = std::sync::atomic::AtomicUsize::new(0);
            let results: Vec<std::sync::Mutex<Option<io::Result<Option<(Vec<u8>, u128)>>>>> =
                (0..files.len()).map(|_| std::sync::Mutex::new(None)).collect();
            std::thread::scope(|s| {
                for _ in 0..workers {
                    s.spawn(|| loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= files.len() {
                            break;
                        }
                        let file = files[i];
                        let item = if archives.contains(file) {
                            Ok(None)
                        } else {
                            read(file).map(|bytes| {
                                let h = hash128(&bytes);
                                Some((bytes, h))
                            })
                        };
                        *results[i].lock().unwrap() = Some(item);
                    });
                }
            });
            Some(results.into_iter().map(|m| m.into_inner().unwrap().unwrap()).collect())
        } else {
            None
        };
        let mut prefetched_iter = prefetched.map(Vec::into_iter);
        for (rel, file) in payload {
            let pre = prefetched_iter.as_mut().and_then(Iterator::next);
            if archives.contains(&file) {
                let (hash, size) = archive_digest(&file)?;
                writeln!(index, "{hash:032x}\t{size}\t{rel}").unwrap();
                continue;
            }
            let (bytes, hash) = match pre {
                Some(res) => res?.unwrap(),
                None => {
                    let bytes = read(&file)?;
                    let hash = hash128(&bytes);
                    (bytes, hash)
                }
            };
            if let Some(map) = keys.as_deref_mut() {
                if rel == "manifest/records.aw2m" {
                    map.manifest_hash = Some(hash);
                }
            }
            let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let key = hex_key(stem);
            write!(index, "{hash:032x}\t{}\t{rel}", bytes.len()).unwrap();
            if let Some(key) =
                key.filter(|k| rel == format!("{}/{}/{k:032x}.aw2s", self.namespace, &stem[..2]))
            {
                let shader =
                    decode_entry(&bytes, key).map_err(|e| invalid(format!("{rel}: {e}")))?;
                let producer = shader.producer.as_str();
                requests::check_producer(policy, &self.namespace, platform, minimum, &shader)
                    .map_err(|e| invalid(format!("{rel}: {e}")))?;
                requests.check(&shader, linked.remove(&key))?;
                if self.gpu_family == 0
                    && !matches!(
                        shader.producer,
                        ShaderProducer::NativeSm13 | ShaderProducer::Naga
                    )
                {
                    return Err(invalid(format!(
                        "{rel}: a Direct3D container requires a GPU family"
                    )));
                }
                if v2 {
                    platform.check_library(&shader.metallib, minimum, &rel)?;
                    write!(index, "\t{producer}").unwrap();
                } else if !shader.metallib.starts_with(b"MTLB") {
                    return Err(invalid(format!("{rel}: missing Metal library")));
                }
                *producers.entry(producer).or_default() += 1;
                if let Some(map) = keys.as_deref_mut() {
                    map.record_library(&shader, hash, &bytes)?;
                }
            } else if (rel == utility_library(false) || rel == utility_library(true))
                && bytes.starts_with(b"MTLB")
            {
                if v2 {
                    platform.check_library(&bytes, minimum, &rel)?;
                }
            } else if requests.check_file(&file, hash)?
                || (self.recipes != 0 && rel == format!("{RECIPES}/records.p2m"))
            {
                // Parsed above.
            } else if key == Some(hash) && file == blob_path(&recipes, hash) && blobs.remove(&hash)
            {
                if direct3d.contains(&hash)
                    && Container::parse(&bytes).is_ok_and(|c| c.is_sm4_bytecode())
                {
                    legacy.insert(hash);
                }
            } else if let Some(input) = key.filter(|_| rel == format!("fxc/{stem}.dxil")) {
                let c = Container::parse(&bytes).map_err(|e| invalid(format!("{rel}: {e}")))?;
                if policy == CompilerPolicy::Native
                    || c.part(dxbc::FOURCC_DXIL).is_none()
                    || c.program().is_none()
                    || !dxbc::verify_checksum(&bytes)
                {
                    return Err(invalid(format!(
                        "{rel}: incompatible or invalid DXBC reflection input"
                    )));
                }
                reflection.insert(input);
            } else {
                return Err(invalid(format!(
                    "unexpected or corrupt precompiled shader resource {rel}"
                )));
            }
            index.push('\n');
        }
        requests.finish()?;
        if !linked.is_empty() {
            return Err(invalid("missing linked stage from shader inventory"));
        }
        if producers.is_empty() || !blobs.is_empty() {
            return Err(invalid(format!(
                "incomplete precompiled cache ({} shaders, {} missing pipeline blobs). Recapture and rebuild",
                producers.values().sum::<usize>(), blobs.len()
            )));
        }
        if policy == CompilerPolicy::Native {
            // Strict players only have the original containers and native reflection.
            // Full coverage is proved by replay before signing. A recipe can generate
            // several keys, and several recipes can share one library.
            if !legacy.is_empty() && !producers.contains_key(ShaderProducer::NativeDxbc.as_str()) {
                return Err(invalid(
                    "legacy DXBC recipes require native DXBC libraries in strict mode",
                ));
            }
        } else if let Some(input) = legacy.difference(&reflection).min() {
            return Err(invalid(format!(
                "missing DXBC reflection input fxc/{input:032x}.dxil. Rebuild the shader bundle"
            )));
        }
        if v2 && !reflection.is_subset(&legacy) {
            return Err(invalid(
                "unexpected DXBC reflection input outside the captured requests and recipes",
            ));
        }
        Ok((index, producers))
    }

    pub fn seal(&self) -> io::Result<()> {
        self.seal_for(Platform::MacOS, DEFAULT_MIN_MACOS)
            .map(|_| ())
    }

    /// Flat iOS bundles carry target-specific libraries and may retain neutral
    /// recipes checked offline. Device pipeline archives stay local.
    pub fn seal_for(&self, platform: Platform, minimum_os: &str) -> io::Result<VerifiedBundle> {
        let (index, producers) = self.inventory(platform, minimum_os, None)?;
        write_atomic(&self.root.join(INDEX), index.as_bytes())?;
        Ok(VerifiedBundle {
            bundle: self.clone(),
            minimum_os: minimum_os.to_owned(),
            producers,
            inventory_hash: hash128(index.as_bytes()),
        })
    }

    pub fn verify(root: &Path) -> io::Result<Self> {
        Ok(Self::verify_for(root, Platform::MacOS)?.bundle)
    }

    pub fn verify_for(root: &Path, platform: Platform) -> io::Result<VerifiedBundle> {
        Self::verify_inventory(root, platform, None)
    }

    fn verify_inventory(
        root: &Path,
        platform: Platform,
        keys: Option<&mut StandaloneKeys>,
    ) -> io::Result<VerifiedBundle> {
        let raw = read_regular_file_nofollow(root, Path::new(INDEX)).map_err(|e| {
            io::Error::new(e.kind(), format!("{}: {e}", root.join(INDEX).display()))
        })?;
        let text =
            std::str::from_utf8(&raw).map_err(|_| invalid("invalid shader index encoding"))?;
        let fields: Vec<_> = text.lines().next().unwrap_or("").split('\t').collect();
        let compatible = match fields.as_slice() {
            [V1, ns, ..] if fields.len() == 8 => {
                platform == Platform::MacOS && namespace_policy(ns) == Some(CompilerPolicy::Msc)
            }
            [V2, ns, _, _, _, _, _, _, policy, target] => {
                *target == platform.as_str()
                    && CompilerPolicy::from_namespace(ns).is_some_and(|p| p.as_str() == *policy)
            }
            _ => false,
        };
        if !compatible {
            return Err(invalid(format!(
                "missing or incompatible precompiled shader index header for {}",
                platform.as_str()
            )));
        }
        let bad = |_| invalid("invalid precompiled shader index number");
        let bundle = Self {
            root: root.to_owned(),
            namespace: fields[1].to_owned(),
            gpu_family: fields[3].parse().map_err(bad)?,
            moltenvk: fields[4]
                .parse()
                .map_err(|_| invalid("invalid Vulkan selection"))?,
            requests: fields[5].parse().map_err(bad)?,
            recipes: fields[6].parse().map_err(bad)?,
        };
        let (actual, producers) = bundle.inventory(platform, fields[2], keys)?;
        if actual != text {
            let line = text
                .lines()
                .zip(actual.lines())
                .take_while(|(a, b)| a == b)
                .count();
            return Err(invalid(format!(
                "precompiled shader index mismatch at line {} (expected {:?}, found {:?}). Restore or rebuild this bundle",
                line + 1, text.lines().nth(line), actual.lines().nth(line)
            )));
        }
        Ok(VerifiedBundle {
            bundle,
            minimum_os: fields[2].to_owned(),
            producers,
            inventory_hash: hash128(&raw),
        })
    }
}

/// Install after manifest defaults and before any shader or pipeline cache is opened.
/// The launcher also supplies its compiled-in namespace so deleting the index cannot
/// turn a release into a development build. Direct runner invocation honors the same index.
pub fn activate_for_executable(exe: &Path) -> io::Result<()> {
    let required = std::env::var_os("PORT_REQUIRED_SHADER_NAMESPACE").is_some();
    let Some(launcher_dir) = exe.parent() else {
        return Err(invalid("missing executable directory"));
    };
    if !required && launcher_dir.file_name().is_none_or(|n| n != "MacOS") {
        return Ok(());
    }
    let contents = launcher_dir
        .parent()
        .ok_or_else(|| invalid("missing Contents directory"))?;
    let root = contents.join("Resources/ShaderCache");
    if !required && !macos_inventory_required(&root)? {
        return Ok(());
    }
    activate_for_replay(&root, None)
}

/// A workspace runner has no launcher pin. Recognize a damaged release by
/// its payload even when the index was removed. Development apps with a
/// bundled helper can still carry loose caches.
pub fn macos_inventory_required(root: &Path) -> io::Result<bool> {
    if root.join(INDEX).try_exists()? || root.join(INDEX).is_symlink() {
        return Ok(true);
    }
    if !root.try_exists()? || root.join("../../MacOS/dxil-metald").is_file() {
        return Ok(false);
    }
    for entry in fs::read_dir(root)? {
        let name = entry?.file_name();
        if name.as_encoded_bytes().starts_with(b"pf2-")
            || name == utility_library(false)
            || name == utility_library(true)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Let an external prewarm runner exercise a signed macOS inventory. Optional
/// cache overrides still get their own subdirectory per complete inventory.
pub fn activate_for_replay(root: &Path, cache_base: Option<&Path>) -> io::Result<()> {
    activate(Bundle::verify_for(root, Platform::MacOS)?, cache_base)
}

// Resolve existing symlinks, including those before a not-yet-created leaf.
fn resolve_destination(destination: &Path) -> io::Result<PathBuf> {
    use std::path::Component;
    let mut resolved = PathBuf::new();
    for component in std::path::absolute(destination)?.components() {
        match component {
            Component::CurDir => continue,
            Component::ParentDir => {
                resolved.pop();
            }
            other => {
                resolved.push(other);
                match fs::symlink_metadata(&resolved) {
                    Ok(_) => resolved = resolved.canonicalize()?,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            }
        }
    }
    Ok(resolved)
}

/// Keep writable device caches and exports out of signed inputs.
pub fn ensure_outside_bundle(root: &Path, destination: &Path) -> io::Result<()> {
    let root = root.canonicalize()?;
    let protected = root
        .ancestors()
        .find(|p| p.extension().is_some_and(|ext| ext == "app"))
        .unwrap_or(&root);
    let resolved = resolve_destination(destination)?;
    if resolved.starts_with(protected) || protected.starts_with(&resolved) {
        return Err(invalid(format!(
            "writable destination {} overlaps precompiled input {}",
            destination.display(),
            protected.display()
        )));
    }
    Ok(())
}

/// A loose export may have an unrelated input, so also inspect the destination.
pub fn ensure_unsealed_destination(destination: &Path) -> io::Result<()> {
    for dir in resolve_destination(destination)?.ancestors() {
        if dir.join(INDEX).try_exists()?
            || (dir.extension().is_some_and(|ext| ext == "app")
                && (dir
                    .join("Contents/Resources/ShaderCache")
                    .join(INDEX)
                    .try_exists()?
                    || dir.join("ShaderCache").join(INDEX).try_exists()?
                    || crate::vulkan_bundle::required(&dir.join("Contents"))?))
        {
            return Err(invalid(format!(
                "refusing to write inside a sealed shader bundle at {}. Export to a new directory",
                dir.display()
            )));
        }
    }
    Ok(())
}

/// A flat iOS app has no generated macOS launcher. Keep the original unindexed
/// MSC cache reader, but never silently downgrade a pf2 payload with a lost index.
pub fn verify_ios_if_present(
    root: &Path,
    platform: Platform,
) -> io::Result<Option<VerifiedBundle>> {
    if platform == Platform::MacOS {
        return Err(invalid("expected an iOS shader target"));
    }
    if root.join(INDEX).try_exists()? || root.join(INDEX).is_symlink() {
        return Bundle::verify_for(root, platform).map(Some);
    }
    if root.try_exists()? {
        for entry in fs::read_dir(root)? {
            let name = entry?.file_name();
            if name.as_encoded_bytes().starts_with(b"pf2-")
                || name == utility_library(false)
                || name == utility_library(true)
            {
                return Err(invalid(
                    "missing precompiled shader index for iOS pf2 cache",
                ));
            }
        }
    }
    Ok(None)
}

#[cfg(target_os = "ios")]
pub fn activate_for_ios_executable(exe: &Path) -> io::Result<()> {
    let platform = if cfg!(target_abi = "sim") {
        Platform::IosSimulator
    } else {
        Platform::Ios
    };
    let root = exe
        .parent()
        .ok_or_else(|| invalid("missing iOS bundle directory"))?
        .join("ShaderCache");
    std::env::set_var("PORT_SHADER_BACKEND", "cache-only");
    if let Some(verified) = verify_ios_if_present(&root, platform)? {
        activate(verified, None)?;
    } else if std::env::var_os("PORT_REQUIRED_SHADER_NAMESPACE").is_some()
        || CompilerPolicy::from_env().map_err(|e| invalid(e.to_string()))? == CompilerPolicy::PreferNative
    {
        return Err(invalid("missing required precompiled iOS shader inventory"));
    }
    Ok(())
}

fn check_family(target: u32, host: u32, archives: bool) -> io::Result<()> {
    if target != 0 && (host < target || (archives && host != target)) {
        let requirement = if archives { "binary archives require exactly" } else { "shaders require at least" };
        return Err(invalid(format!("precompiled {requirement} Apple{}, device selects Apple{}", target - 1000, host - 1000)));
    }
    Ok(())
}

fn activate(verified: VerifiedBundle, cache_base: Option<&Path>) -> io::Result<()> {
    let mut bundle = verified.bundle;
    bundle.root = bundle.root.canonicalize()?;
    let policy = bundle.policy();
    if active().is_some() {
        return Err(invalid("precompiled shader policy already installed"));
    }
    if std::env::var_os("PORT_REQUIRED_SHADER_NAMESPACE")
        .is_some_and(|s| s != bundle.namespace.as_str())
    {
        return Err(invalid(
            "launcher and precompiled shader namespace disagree",
        ));
    }
    if std::env::var_os("PORT_SHADER_COMPILER").is_some()
        && CompilerPolicy::from_env().map_err(|e| invalid(e.to_string()))? != policy
    {
        return Err(invalid(format!(
            "PORT_SHADER_COMPILER disagrees with sealed {} policy",
            policy.as_str()
        )));
    }
    let host = crate::compiler::default_min_gpu_family() as u32;
    check_family(bundle.gpu_family, host, bundle.native_archives().next().is_some())?;
    #[cfg(feature = "metal")]
    if bundle.gpu_family != 0 {
        use objc2_metal::{MTLCreateSystemDefaultDevice, MTLDevice, MTLGPUFamily};
        if let Some(device) = MTLCreateSystemDefaultDevice() {
            if !device.supportsFamily(MTLGPUFamily::Apple7) {
                return Err(invalid("sealed shaders require Apple7 or newer"));
            }
        }
    }
    #[cfg(feature = "metal")]
    if bundle.utility_path().is_some() {
        let required_rtz = crate::native::env_rtz_fp_conversion().or_else(|| {
            (!crate::native_dxil::Profile::from_env().is_ok_and(|p| p.is_compat())).then_some(false)
        });
        if let Some(rtz) = required_rtz {
            if !bundle.root.join(utility_library(rtz)).is_file() {
                return Err(invalid("the requested Metal rounding mode differs from the precompiled utility library. Restore the packaged settings or rebuild"));
            }
        }
    }
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    // Two builds of the same game can have identical recipes but different AIR
    // or bundled archives. A warm marker for one cannot establish coverage for
    // the other. The sealed inventory covers the manifest and all three inputs.
    let writable = cache_base
        .map(Path::to_owned)
        .unwrap_or_else(|| {
            home.map(|h| h.join("Library/Caches"))
                .unwrap_or_else(std::env::temp_dir)
                .join("port-factory/precompiled")
        })
        .join(format!("{:032x}", verified.inventory_hash));
    ensure_outside_bundle(&bundle.root, &writable.join("pso"))?;
    std::env::set_var("PORT_SHADER_COMPILER", policy.as_str());
    for prefix in ["PORT", "AW2"] {
        std::env::set_var(format!("{prefix}_SHADER_BACKEND"), "cache-only");
        std::env::set_var(format!("{prefix}_SHADER_FINGERPRINT"), &bundle.namespace);
        std::env::set_var(format!("{prefix}_PSO_CACHE"), writable.join("pso"));
        for key in ["SHADER_CACHE", "SHADER_MANIFEST", "PSO_MANIFEST"] {
            std::env::set_var(format!("{prefix}_{key}"), "0");
        }
    }
    std::env::set_var("PORT_SHADER_CACHE_FALLBACK", &bundle.root);
    for name in [
        "PORT_SHADER_TARGET",
        "PORT_SHADER_SELECTION",
        "PORT_PRECOMPILED_EXPORT_REFLECTION",
        "PORT_METAL_UTILITY_EXPORT",
        "PORT_METAL_PIPELINE_EXPORT",
        "PORT_SHADERD",
        "AW2_SHADERD",
        "METAL_IRCONVERTER_DYLIB",
        "AW2_DXILCONV",
        "PORT_SHADER_MANIFEST_FALLBACK",
        "PORT_PSO_MANIFEST_FALLBACK",
    ] {
        std::env::remove_var(name);
    }
    ACTIVE
        .set(bundle)
        .map_err(|_| invalid("precompiled shader policy already installed"))
}

#[cfg(test)]
mod tests;
