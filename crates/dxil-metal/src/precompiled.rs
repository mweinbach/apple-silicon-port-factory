//! Contract shared by the macOS packager, bundle verifier and runner.
//! Code signing seals the index. Content hashes additionally identify missing, stale
//! or mixed files on transport and bind the cache to the bundled game manifest.

use crate::{
    cache::decode_entry,
    compiler::DEFAULT_MIN_MACOS,
    hash::hash128,
    pso_manifest::{blob_path, PortablePsoManifest},
};
use std::{
    collections::BTreeMap,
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
const VERSION: &str = "port-precompiled-v1";

#[derive(Debug, Clone)]
pub struct Bundle {
    pub root: PathBuf,
    pub namespace: String,
    pub gpu_family: u32,
    pub moltenvk: bool,
    pub requests: usize,
    pub recipes: usize,
}

static ACTIVE: OnceLock<Bundle> = OnceLock::new();

pub fn active() -> Option<&'static Bundle> {
    ACTIVE.get()
}

pub fn legacy_path(root: &Path, dxbc: &[u8]) -> PathBuf {
    root.join("fxc")
        .join(format!("{:032x}.dxil", hash128(dxbc)))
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
        } else if name != ".DS_Store" && !name.as_encoded_bytes().starts_with(b"._") {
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
    (s.len() == 32)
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

    // The first line records the build inputs. The sorted remaining lines cover every
    // payload file, including the generated stage-in shaders absent from the request log.
    fn inventory(&self) -> io::Result<String> {
        use std::fmt::Write;
        if !self.namespace.starts_with("ir")
            || !self
                .namespace
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
            || self.requests == 0
            || self.recipes == 0
            || !(1007..=1009).contains(&self.gpu_family)
        {
            return Err(invalid("invalid precompiled shader profile"));
        }
        let resources = self
            .root
            .parent()
            .ok_or_else(|| invalid("missing Resources directory"))?;
        let game = hash128(&read(&resources.join("game.toml"))?);
        let mut index = format!(
            "{VERSION}\t{}\t{DEFAULT_MIN_MACOS}\t{}\t{}\t{}\t{}\t{game:032x}\n",
            self.namespace, self.gpu_family, self.moltenvk, self.requests, self.recipes
        );
        if fs::symlink_metadata(&self.root)?.file_type().is_symlink() {
            return Err(invalid(
                "shader cache must be a directory inside the bundle",
            ));
        }
        let mut payload = BTreeMap::new();
        files(&self.root, &self.root, &mut payload)?;
        let archives: std::collections::HashSet<_> = self.native_archives().collect();
        let utility_count = [false, true]
            .iter()
            .filter(|&&rtz| payload.contains_key(utility_library(rtz)))
            .count();
        if utility_count > 1 || (!archives.is_empty() && utility_count == 0) {
            return Err(invalid(
                "expected at most one utility library, required for native archives",
            ));
        }
        let manifest = PortablePsoManifest::load(self.root.join(RECIPES)).map_err(invalid)?;
        if !manifest.clean_tail || manifest.entries.len() != self.recipes {
            return Err(invalid("incomplete precompiled pipeline manifest"));
        }
        let mut blobs = std::collections::HashSet::new();
        for entry in &manifest.entries {
            entry.recipe.visit_blob_hashes(|h| {
                blobs.insert(h);
            });
        }
        let mut shaders = 0;
        for (rel, file) in payload {
            if archives.contains(&file) {
                let (hash, size) = archive_digest(&file)?;
                writeln!(index, "{hash:032x}\t{size}\t{rel}").unwrap();
                continue;
            }
            let bytes = read(&file)?;
            let hash = hash128(&bytes);
            let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let key = hex_key(stem);
            if let Some(key) =
                key.filter(|k| rel == format!("{}/{}/{k:032x}.aw2s", self.namespace, &stem[..2]))
            {
                let shader =
                    decode_entry(&bytes, key).map_err(|e| invalid(format!("{rel}: {e}")))?;
                if !shader.metallib.starts_with(b"MTLB") {
                    return Err(invalid(format!("{rel}: missing Metal library")));
                }
                shaders += 1;
            } else if (rel == utility_library(false) || rel == utility_library(true))
                && bytes.starts_with(b"MTLB")
            {
                // The signed launcher also checks both dispatch variants of every kernel.
            } else if rel == format!("{RECIPES}/records.p2m") {
                // Parsed above.
            } else if key == Some(hash)
                && file == blob_path(manifest.dir(), hash)
                && blobs.remove(&hash)
            {
                // The name binds the blob to a live recipe.
            } else if key.is_some() && rel == format!("fxc/{stem}.dxil") {
                crate::dxbc::Container::parse(&bytes)
                    .map_err(|e| invalid(format!("{rel}: {e}")))?;
            } else {
                return Err(invalid(format!(
                    "unexpected or corrupt precompiled shader resource {rel}"
                )));
            }
            writeln!(index, "{hash:032x}\t{}\t{rel}", bytes.len()).unwrap();
        }
        if shaders == 0 || !blobs.is_empty() {
            return Err(invalid(format!(
                "incomplete precompiled cache ({shaders} shaders, {} missing pipeline blobs)",
                blobs.len()
            )));
        }
        Ok(index)
    }

    pub fn seal(&self) -> io::Result<()> {
        fs::write(self.root.join(INDEX), self.inventory()?)
    }

    pub fn verify(root: &Path) -> io::Result<Self> {
        let raw = crate::pso_manifest::read_regular_file_nofollow(root, Path::new(INDEX)).map_err(
            |e| io::Error::new(e.kind(), format!("{}: {e}", root.join(INDEX).display())),
        )?;
        let text =
            std::str::from_utf8(&raw).map_err(|_| invalid("invalid shader index encoding"))?;
        let fields: Vec<_> = text.lines().next().unwrap_or("").split('\t').collect();
        if fields.len() != 8 || fields[0] != VERSION || fields[2] != DEFAULT_MIN_MACOS {
            return Err(invalid(
                "missing or incompatible precompiled shader index header",
            ));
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
        let actual = bundle.inventory()?;
        if actual != text {
            let line = text
                .lines()
                .zip(actual.lines())
                .take_while(|(a, b)| a == b)
                .count();
            return Err(invalid(format!(
                "precompiled shader index mismatch at line {} (expected {:?}, found {:?})",
                line + 1,
                text.lines().nth(line),
                actual.lines().nth(line)
            )));
        }
        Ok(bundle)
    }
}

/// Install after manifest defaults and before any shader or pipeline cache is opened.
/// The launcher also supplies its compiled-in namespace so deleting the index cannot
/// turn a release into a development build. Direct runner invocation honors the same index.
pub fn activate_for_executable(exe: &Path) -> io::Result<()> {
    let expected = std::env::var("PORT_REQUIRED_SHADER_NAMESPACE").ok();
    let Some(contents) = exe.parent().and_then(Path::parent) else {
        return Ok(());
    };
    let root = contents.join("Resources/ShaderCache");
    if expected.is_none()
        && !(exe
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|n| n == "MacOS")
            && root.join(INDEX).try_exists()?)
    {
        return Ok(());
    }
    let bundle = Bundle::verify(&root)?;
    if expected.is_some_and(|s| s != bundle.namespace) {
        return Err(invalid(
            "launcher and precompiled shader namespace disagree",
        ));
    }
    let family = crate::CompileOptions::default().min_gpu_family as u32;
    if family != bundle.gpu_family {
        return Err(invalid(format!(
            "precompiled shaders target GPU family {}, this runtime selects {family}",
            bundle.gpu_family
        )));
    }
    #[cfg(feature = "metal")]
    if bundle.utility_path().is_some()
        && !root
            .join(utility_library(
                crate::pso_cache::rtz_fp_conversion_enabled(),
            ))
            .is_file()
    {
        return Err(invalid("the requested Metal rounding mode differs from the precompiled utility library. Restore the packaged settings or rebuild"));
    }
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    // Two builds of the same game can have identical recipes but different AIR
    // or bundled archives. A warm marker for one cannot establish coverage for
    // the other. The sealed inventory covers the manifest and all three inputs.
    let writable = home
        .map(|h| h.join("Library/Caches"))
        .unwrap_or_else(std::env::temp_dir)
        .join("port-factory/precompiled")
        .join(format!("{:032x}", hash128(&read(&root.join(INDEX))?)));
    std::env::set_var("PORT_SHADER_BACKEND", "cache-only");
    std::env::set_var("PORT_SHADER_FINGERPRINT", &bundle.namespace);
    std::env::set_var("PORT_SHADER_CACHE_FALLBACK", &root);
    std::env::set_var("PORT_PSO_CACHE", writable.join("pso"));
    for name in [
        "PORT_SHADER_CACHE",
        "AW2_SHADER_CACHE",
        "PORT_SHADER_MANIFEST",
        "PORT_PSO_MANIFEST",
    ] {
        std::env::set_var(name, "0");
    }
    for name in [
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
