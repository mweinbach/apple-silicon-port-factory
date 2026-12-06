//! Prepare the same indirect, clear, presentation and ray tracing functions
//! for an unsealed shader store that a packaged player loads from its bundle.
//! A directory is published only after compilation and receipt creation.
//! The checksum detects stale and damaged local files. Signing is separate.

use anyhow::{bail, ensure, Context, Result};
use dxil_metal::{
    hash::{hash128, KeyHasher},
    precompiled, pso_cache,
};
use std::{
    ffi::CString,
    fs, io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::SystemTime,
};

fn identity(source: &str, rtz: bool) -> String {
    let mut k = KeyHasher::new("portable macOS utility Metal 4.1 v1");
    k.bytes(dxil_metal::compiler::DEFAULT_MIN_MACOS.as_bytes());
    k.u32(u32::from(rtz));
    k.bytes(source.as_bytes());
    format!("{:032x}", k.finish())
}

fn receipt(id: &str, file: &Path) -> Result<String> {
    ensure!(
        fs::symlink_metadata(file)?.is_file(),
        "expected a regular library"
    );
    let bytes = fs::read(file)?;
    ensure!(bytes.starts_with(b"MTLB"), "expected a Metal library");
    Ok(format!("{id} {} {:032x}\n", bytes.len(), hash128(&bytes)))
}

fn verify(root: &Path, id: &str, rtz: bool) -> Result<PathBuf> {
    let dir = root.join(id);
    ensure!(fs::symlink_metadata(&dir)?.is_dir(), "expected a directory");
    let file = dir.join(precompiled::utility_library(rtz));
    let index = dir.join("receipt.txt");
    ensure!(fs::symlink_metadata(&index)?.is_file(), "missing receipt");
    ensure!(
        fs::read_to_string(index)? == receipt(id, &file)?,
        "utility library checksum mismatch"
    );
    Ok(file.canonicalize()?)
}

// Even a dangling entry belongs to an existing publication. A preparation
// run may fill an absent key, but must never replace a damaged one.
fn absent(entry: &Path) -> Result<bool> {
    match fs::symlink_metadata(entry) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.into()),
    }
}

// std::fs::rename may replace an empty directory created by another
// process after our miss. The publication must be all or nothing even in
// that case. The caller verifies the winner before selecting its library.
fn publish_once(tmp: &Path, dest: &Path) -> io::Result<()> {
    let from = CString::new(tmp.as_os_str().as_bytes())?;
    let to = CString::new(dest.as_os_str().as_bytes())?;
    // SAFETY: Both paths remain live, NUL-terminated strings for this call.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::AlreadyExists {
        return Ok(());
    }
    Err(error)
}

fn publish(root: &Path, id: &str, source: &str, rtz: bool) -> Result<()> {
    fs::create_dir_all(root)?;
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_nanos();
    let tmp = root.join(format!(".prepare-{}-{stamp}", std::process::id()));
    fs::create_dir(&tmp)?;
    let result = (|| -> Result<()> {
        port_factory::steam_library::compile_utility_library(&tmp, source, rtz)?;
        let file = tmp.join(precompiled::utility_library(rtz));
        fs::write(tmp.join("receipt.txt"), receipt(id, &file)?)?;
        // Keep only the portable binary and its receipt.
        fs::remove_file(tmp.join("utilities.metal"))?;
        publish_once(&tmp, &root.join(id))?;
        Ok(())
    })();
    if tmp.exists() {
        let _ = fs::remove_dir_all(tmp);
    }
    result
}

pub(crate) fn select(preparing: bool) -> Result<()> {
    if precompiled::sealed() {
        return Ok(());
    }
    let Some(root) = std::env::var_os("PORT_METAL_UTILITY_DIR").filter(|v| !v.is_empty()) else {
        return Ok(());
    };
    if pso_cache::export_dir().is_some()
        || std::env::var_os("PORT_METAL_UTILITY_EXPORT").is_some_and(|v| !v.is_empty())
    {
        bail!("a loose utility cache cannot be combined with a Metal export");
    }
    let root = PathBuf::from(root);
    let source = d3d12_metal::metal::clear::bundled_source();
    let rtz = pso_cache::rtz_fp_conversion_enabled();
    let id = identity(&source, rtz);
    if preparing && !dxil_metal::cache::source_compilation_disabled() && absent(&root.join(&id))? {
        ensure!(
            dxil_metal::native::native_target()?.platform == precompiled::Platform::MacOS,
            "loose utility preparation requires a macOS target"
        );
        publish(&root, &id, &source, rtz).context("preparing loose Metal utilities")?;
    }
    let file = verify(&root, &id, rtz).with_context(|| {
        format!(
            "invalid or missing loose Metal utilities {id} under {}",
            root.display()
        )
    })?;
    pso_cache::install_loose_utility_library(file)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utility_identity_covers_source_and_rounding() {
        let first = identity("first", false);
        assert_ne!(first, identity("second", false));
        assert_ne!(first, identity("first", true));
        assert_eq!(first, identity("first", false));
    }

    #[test]
    fn publication_preserves_dangling_and_empty_entries() {
        let root = std::env::temp_dir().join(format!(
            "utility-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let id = identity("test", false);
        let dir = root.join(&id);
        assert!(absent(&dir).unwrap());
        std::os::unix::fs::symlink("missing", &dir).unwrap();
        assert!(!absent(&dir).unwrap());
        assert!(verify(&root, &id, false).is_err());
        let tmp = root.join("staging");
        fs::create_dir(&tmp).unwrap();
        fs::write(tmp.join("sentinel"), b"new").unwrap();
        publish_once(&tmp, &dir).unwrap();
        assert!(dir.is_symlink());
        fs::remove_file(&dir).unwrap();

        fs::create_dir(&dir).unwrap();
        publish_once(&tmp, &dir).unwrap();
        assert!(!dir.join("sentinel").exists());
        assert!(verify(&root, &id, false).is_err());
        fs::remove_dir(&dir).unwrap();
        publish_once(&tmp, &dir).unwrap();
        assert!(!tmp.exists());
        assert_eq!(fs::read(dir.join("sentinel")).unwrap(), b"new");
        fs::remove_dir_all(root).unwrap();
    }
}
