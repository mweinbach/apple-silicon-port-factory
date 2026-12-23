//! Read the local PlayStation PC runtime redistributable without executing MSI
//! custom actions. Only the two verified files needed by the offline provider
//! are exposed. The title still performs its normal on-disk signature check.

use crate::bundle_codesign::{hex_encode, sha256_bytes};
use crate::msi_cab::{extract_cab_file, MsiPackage};
use anyhow::{ensure, Context, Result};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const VERSION: &str = "3.50.00.11";
pub const SERIES_DIR: &str = r"C:\ProgramData\Sony Interactive Entertainment Inc\PSPC_SDK\S22";
pub const INSTALLER: &str = "PsPcSdkRuntimeInstaller.msi";

struct Payload<'a> {
    name: &'a str,
    size: usize,
    sha256: &'a str,
}

// Pin the tested ABI and the executable controller driver independently of
// installer filenames, cabinet ordering, MSI metadata, or previous cache hits.
const FILES: [Payload; 2] = [
    Payload {
        name: "PsPcSdk.dll",
        size: 4_682_920,
        sha256: "1c9e65e5363cd0f983279ede2a02febc4e9965b842af82264ed1c49e339323af",
    },
    Payload {
        name: "libScePad.dll",
        size: 227_496,
        sha256: "8c4a63af49ea42030003bd853e28a46194f238bb2c8f8b3f1b288ff39f3fadab",
    },
];

impl Payload<'_> {
    fn matches(&self, bytes: &[u8]) -> bool {
        bytes.len() == self.size && hex_encode(&sha256_bytes(bytes)) == self.sha256
    }

    fn verify(&self, bytes: Vec<u8>) -> Result<Vec<u8>> {
        ensure!(
            self.matches(&bytes),
            "unexpected contents for {} in PlayStation PC SDK {VERSION}",
            self.name
        );
        Ok(bytes)
    }

    fn cached(&self, dir: &Path) -> bool {
        let file = dir.join(self.name);
        file.symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() == self.size as u64)
            && fs::read(file).is_ok_and(|bytes| self.matches(&bytes))
    }

    fn extract(&self, package: &mut MsiPackage) -> Result<Vec<u8>> {
        // FileName may be short|long. The File key names the member inside
        // the cabinet. Neither MSI value ever becomes a host output path.
        let mut matched = None;
        for row in package.select("File", &["File", "FileName", "Sequence"])? {
            let name = row[1].as_str().context("invalid FileName")?;
            if name
                .rsplit('|')
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case(self.name))
            {
                ensure!(matched.is_none(), "ambiguous MSI member {}", self.name);
                let key = row[0].as_str().context("invalid File key")?.to_owned();
                let sequence = row[2]
                    .as_int()
                    .filter(|&i| i > 0)
                    .context("invalid Sequence")?;
                matched = Some((key, sequence));
            }
        }
        let (key, sequence) = matched.with_context(|| format!("installer lacks {}", self.name))?;
        let row = package
            .select("Media", &["LastSequence", "Cabinet"])?
            .into_iter()
            .filter_map(|r| Some((r[0].as_int()?, r)))
            .filter(|(end, _)| *end >= sequence)
            .min_by_key(|(end, _)| *end)
            .context("missing MSI media")?
            .1;
        let stream = row[1]
            .as_str()
            .and_then(|s| s.strip_prefix('#'))
            .context("expected an embedded cabinet")?;
        let cab = package.read_stream(stream)?;
        let bytes = extract_cab_file(&cab, &key, self.size)?;
        self.verify(bytes)
    }
}

/// Recheck the exact image the loader is about to map, including cache hits.
pub fn matches_image(name: &str, bytes: &[u8]) -> bool {
    FILES
        .iter()
        .any(|file| file.name.eq_ignore_ascii_case(name) && file.matches(bytes))
}

pub fn matches_runtime(version_dir: &Path) -> bool {
    FILES.iter().all(|file| file.cached(version_dir))
}

/// Return a private S22 directory to mount for this process. Never modify a
/// user's existing Windows installation or the signed application bundle.
pub fn prepare(installer: &Path, cache: &Path) -> Result<PathBuf> {
    let series = cache.join("S22");
    stage(installer, &series.join(VERSION), &FILES)
        .with_context(|| format!("reading {}", installer.display()))?;
    Ok(series)
}

fn stage(installer: &Path, dir: &Path, files: &[Payload<'_>]) -> Result<()> {
    let mut package = MsiPackage::open(installer)?;
    let supported = package
        .select("Property", &["Property", "Value"])?
        .into_iter()
        .any(|r| r[0].as_str() == Some("ProductVersion") && r[1].as_str() == Some(VERSION));
    ensure!(supported, "expected PlayStation PC SDK {VERSION}");

    // Verify everything before publishing any new file. Concurrent launches
    // can atomically replace the same member with identical verified bytes.
    let mut pending = Vec::new();
    for file in files {
        if !file.cached(dir) {
            pending.push((file.name, file.extract(&mut package)?));
        }
    }
    if !pending.is_empty() {
        fs::create_dir_all(dir)?;
    }
    for (name, bytes) in pending {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".{name}.{}.{id}", std::process::id()));
        let mut output = File::create_new(&tmp)?;
        if let Err(e) = output
            .write_all(&bytes)
            .and_then(|_| fs::rename(&tmp, dir.join(name)))
        {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle_common::TempDirGuard;

    fn fixture(path: &Path, version: &str, cabinet: &str) -> Result<()> {
        // Deliberately list the later range first. No filenames from these
        // tables may be used as host paths, including the member keys.
        crate::msi_cab::build_test_msi(
            path,
            version,
            &[
                (1, 8, "Pad.dll", "pad_key", cabinet, b"pad"),
                (2, 4, "SDK~1.DLL|Sdk.dll", "sdk_key", "#first", b"sdk"),
            ],
            false,
        )
    }

    #[test]
    fn stages_verified_members_from_multiple_cabinets_and_repairs_cache() -> Result<()> {
        let root = TempDirGuard::create_unique("pspc-test")?;
        let installer = root.path().join(INSTALLER);
        fixture(&installer, VERSION, "#second")?;
        let dest = root.path().join("runtime");
        let files = [
            Payload {
                name: "SDK.dll",
                size: 3,
                sha256: &hex_encode(&sha256_bytes(b"sdk")),
            },
            Payload {
                name: "Pad.dll",
                size: 3,
                sha256: &hex_encode(&sha256_bytes(b"pad")),
            },
        ];
        stage(&installer, &dest, &files)?;
        assert_eq!(fs::read(dest.join("SDK.dll"))?, b"sdk");
        assert_eq!(fs::read(dest.join("Pad.dll"))?, b"pad");
        let stamp = dest.join("SDK.dll").metadata()?.modified()?;
        fs::write(dest.join("Pad.dll"), b"bad")?;
        stage(&installer, &dest, &files)?;
        assert_eq!(dest.join("SDK.dll").metadata()?.modified()?, stamp);
        assert_eq!(fs::read(dest.join("Pad.dll"))?, b"pad");
        assert_eq!(fs::read_dir(&dest)?.count(), 2);
        Ok(())
    }

    #[test]
    fn rejects_wrong_version_external_cabinets_and_bad_bytes_before_publish() -> Result<()> {
        let root = TempDirGuard::create_unique("pspc-test")?;
        let dest = root.path().join("runtime");
        let files = [
            Payload {
                name: "Sdk.dll",
                size: 3,
                sha256: &hex_encode(&sha256_bytes(b"sdk")),
            },
            Payload {
                name: "Pad.dll",
                size: 3,
                sha256: &hex_encode(&sha256_bytes(b"bad")),
            },
        ];
        for (version, cabinet, why) in [
            ("1.0", "#second", "expected PlayStation"),
            (VERSION, "../second", "embedded cabinet"),
            (VERSION, "#second", "unexpected contents"),
        ] {
            let installer = root.path().join(why);
            fixture(&installer, version, cabinet)?;
            assert!(stage(&installer, &dest, &files)
                .unwrap_err()
                .to_string()
                .contains(why));
            assert!(!dest.exists());
        }
        Ok(())
    }
}
