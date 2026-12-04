//! Read the local PlayStation PC runtime redistributable without executing MSI
//! custom actions. Only the two verified files needed by the offline provider
//! are exposed. The title still performs its normal on-disk signature check.

use crate::bundle_codesign::{hex_encode, sha256_bytes};
use anyhow::{ensure, Context, Result};
use std::fs::{self, File};
use std::io::{Read, Write};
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

    fn read(&self, reader: impl Read) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        reader.take(self.size as u64 + 1).read_to_end(&mut bytes)?;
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
            && File::open(file)
                .ok()
                .and_then(|f| self.read(f).ok())
                .is_some()
    }

    fn extract(&self, package: &mut msi::Package<File>) -> Result<Vec<u8>> {
        // FileName may be short|long. The File key names the member inside
        // the cabinet. Neither MSI value ever becomes a host output path.
        let files = msi::Select::table("File").columns(&["File", "FileName", "Sequence"]);
        let mut matched = None;
        for row in package.select_rows(files)? {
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
        let media = msi::Select::table("Media").columns(&["LastSequence", "Cabinet"]);
        let row = package
            .select_rows(media)?
            .filter_map(|r| Some((r[0].as_int()?, r)))
            .filter(|(end, _)| *end >= sequence)
            .min_by_key(|(end, _)| *end)
            .context("missing MSI media")?
            .1;
        let stream = row[1]
            .as_str()
            .and_then(|s| s.strip_prefix('#'))
            .context("expected an embedded cabinet")?;
        let mut cabinet = cab::Cabinet::new(package.read_stream(stream)?)?;
        self.read(cabinet.read_file(&key)?)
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
    let mut package = msi::open(installer)?;
    let props = msi::Select::table("Property").columns(&["Property", "Value"]);
    let supported = package
        .select_rows(props)?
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
    use msi::{Column, Insert, Package, PackageType, Value};
    use std::io::Cursor;

    fn fixture(path: &Path, version: &str, cabinet: &str) -> Result<()> {
        let mut package = Package::create(PackageType::Installer, File::create_new(path)?)?;
        let text = |s: &str| Value::Str(s.to_owned());
        package.create_table(
            "Property",
            vec![
                Column::build("Property").primary_key().string(64),
                Column::build("Value").string(64),
            ],
        )?;
        package.insert_rows(
            Insert::into("Property").row(vec![text("ProductVersion"), text(version)]),
        )?;
        package.create_table(
            "File",
            vec![
                Column::build("File").primary_key().string(64),
                Column::build("FileName").string(64),
                Column::build("Sequence").int16(),
            ],
        )?;
        package.create_table(
            "Media",
            vec![
                Column::build("DiskId").primary_key().int16(),
                Column::build("LastSequence").int16(),
                Column::build("Cabinet").string(64),
            ],
        )?;
        // Deliberately list the later range first. No filenames from these
        // tables may be used as host paths, including the member keys.
        for (id, end, name, key, stream, bytes) in [
            (1, 8, "Pad.dll", "pad_key", cabinet, b"pad".as_slice()),
            (
                2,
                4,
                "SDK~1.DLL|Sdk.dll",
                "sdk_key",
                "#first",
                b"sdk".as_slice(),
            ),
        ] {
            package.insert_rows(Insert::into("File").row(vec![
                text(key),
                text(name),
                Value::Int(end),
            ]))?;
            package.insert_rows(Insert::into("Media").row(vec![
                Value::Int(id),
                Value::Int(end),
                text(stream),
            ]))?;
            if let Some(stream) = stream.strip_prefix('#') {
                let mut builder = cab::CabinetBuilder::new();
                builder
                    .add_folder(cab::CompressionType::MsZip)
                    .add_file(key);
                let mut writer = builder.build(Cursor::new(Vec::new()))?;
                writer.next_file()?.unwrap().write_all(bytes)?;
                package
                    .write_stream(stream)?
                    .write_all(&writer.finish()?.into_inner())?;
            }
        }
        package.flush()?;
        Ok(())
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
