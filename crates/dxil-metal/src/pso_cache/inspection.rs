//! Read the device index without running the compiler or cache housekeeping.
//! This stricter diagnostic requires a closed set of archive/index pairs.
//! Runtime lookup can still probe a legacy archive with no usable index.

use super::{
    check_archive_file, device_dir_name, device_identity, idx_path, read_archive_index,
    ARCHIVE_EXT, DIR_LOCK_FILE, IDX_EXT, KIND_COMPUTE, TMP_PREFIX,
};
use crate::pso_manifest::open_regular_file_nofollow;
use objc2::runtime::ProtocolObject;
use objc2_metal::MTLDevice;
use std::collections::HashSet;
use std::io::{self, ErrorKind, Read};
use std::path::Path;

/// Unique device keys advertised by the checked indexes for one GPU and OS.
/// A key in this set does not establish that Metal can load the pipeline.
#[derive(Debug, Default)]
pub struct DevicePipelineIndex {
    pub archives: usize,
    pub legacy_indexes: usize,
    pub archives_with_unkeyed_pipelines: usize,
    pub entries: usize,
    pub compute: HashSet<u128>,
    pub render: HashSet<u128>,
}

impl DevicePipelineIndex {
    /// Inspect the current device under the supplied PSO root, without creating files.
    /// Report a busy cache instead of waiting for a writer or returning a partial set.
    pub fn read(pso_root: &Path, device: &ProtocolObject<dyn MTLDevice>) -> io::Result<Self> {
        Self::read_dir(
            &pso_root.join(device_dir_name(device)),
            &device_identity(device),
        )
    }

    fn read_dir(dir: &Path, identity: &str) -> io::Result<Self> {
        let bad = |why: &str| io::Error::new(ErrorKind::InvalidData, why.to_owned());
        if !dir.symlink_metadata()?.is_dir() {
            return Err(bad("expected a regular device cache directory"));
        }
        let lock = open_regular_file_nofollow(dir, Path::new(DIR_LOCK_FILE))?;
        lock.try_lock_shared().map_err(io::Error::from)?;
        let device = open_regular_file_nofollow(dir, Path::new("device.txt"))?;
        let mut recorded = Vec::new();
        device
            .take(identity.len() as u64 + 1)
            .read_to_end(&mut recorded)?;
        if recorded != identity.as_bytes() {
            return Err(bad("device identity mismatch"));
        }
        let mut archives = Vec::new();
        let mut indexes = HashSet::new();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            if entry
                .file_name()
                .as_encoded_bytes()
                .starts_with(TMP_PREFIX.as_bytes())
            {
                continue;
            }
            let file = entry.path();
            let extension = file.extension().and_then(|x| x.to_str());
            if !matches!(extension, Some(ARCHIVE_EXT | IDX_EXT)) {
                continue;
            }
            if !entry.file_type()?.is_file() {
                return Err(bad(&format!("expected regular file {}", file.display())));
            }
            if extension == Some(ARCHIVE_EXT) {
                archives.push(file);
            } else {
                indexes.insert(file);
            }
        }
        archives.sort_unstable();
        let mut result = Self::default();
        for archive in archives {
            let index = idx_path(&archive);
            if !indexes.remove(&index) {
                return Err(bad(&format!("missing pipeline index {}", index.display())));
            }
            check_archive_file(&archive).map_err(|e| bad(&e.to_string()))?;
            let parsed = read_archive_index(&archive)
                .ok_or_else(|| bad(&format!("invalid pipeline index {}", index.display())))?;
            result.archives += 1;
            match parsed.has_unkeyed {
                None => result.legacy_indexes += 1,
                Some(true) => result.archives_with_unkeyed_pipelines += 1,
                Some(false) => {}
            }
            result.entries += parsed.keys.len();
            for (kind, key) in parsed.keys {
                if kind == KIND_COMPUTE {
                    result.compute.insert(key);
                } else {
                    result.render.insert(key);
                }
            }
        }
        if !indexes.is_empty() {
            return Err(bad("pipeline index without a matching archive"));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pso_cache::{encode_archive_index, KIND_RENDER, TMP_SEQ};
    use std::fs;
    use std::sync::atomic::Ordering;

    #[test]
    fn inventory_is_read_only_and_never_silently_omits_a_shard() {
        let dir = std::env::temp_dir().join(format!(
            "device-index-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let read = || DevicePipelineIndex::read_dir(&dir, "gpu");
        fs::create_dir(&dir).unwrap();
        assert!(read().is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let guard = fs::File::create(dir.join(DIR_LOCK_FILE)).unwrap();
        fs::write(dir.join("device.txt"), "other").unwrap();
        assert!(read().is_err());
        fs::write(dir.join("device.txt"), "gpu").unwrap();
        guard.try_lock().unwrap();
        assert_eq!(read().unwrap_err().kind(), ErrorKind::WouldBlock);
        drop(guard);
        assert_eq!(read().unwrap().archives, 0);
        let a = dir.join("one.mtl4a");
        let b = dir.join("two.mtl4a");
        // Exercise the container and index parser only. This is no GPU binary.
        let words = [0xcbfe_babe_u32, 1, 0, 0, 28, 4, 0, 0];
        let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_be_bytes).collect();
        fs::write(&a, &bytes).unwrap();
        assert!(read().is_err());
        let keys = [(KIND_COMPUTE, 7), (KIND_RENDER, 7)];
        let idx = encode_archive_index(bytes.len() as u64, &keys, true);
        fs::write(idx_path(&a), &idx).unwrap();
        fs::write(idx_path(&b), &idx).unwrap();
        assert!(read().is_err());
        fs::write(&b, &bytes).unwrap();
        let snapshot = read().unwrap();
        assert_eq!(snapshot.entries, 4);
        assert_eq!(snapshot.archives_with_unkeyed_pipelines, 2);
        assert_eq!(snapshot.compute, HashSet::from([7]));
        assert_eq!(snapshot.render, HashSet::from([7]));
        fs::write(&b, [0u8; 32]).unwrap();
        assert!(read().is_err());
        fs::write(&b, &bytes).unwrap();
        fs::write(idx_path(&b), &idx[1..]).unwrap();
        assert!(read().is_err());
        assert_eq!(fs::read(&a).unwrap(), bytes);
        assert_eq!(fs::read(idx_path(&a)).unwrap(), idx);
        assert_eq!(fs::read(idx_path(&b)).unwrap(), &idx[1..]);
        fs::remove_dir_all(dir).unwrap();
    }
}
