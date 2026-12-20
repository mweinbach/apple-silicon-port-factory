//! Payload-only estimates. No conversion tools, external repackers, or
//! temporary copies. Unmeasured conversion savings are always zero.
use super::{dds_plan, StorageOptOptions};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{fs, io::Read, path::Path};

#[cfg(unix)]
fn volume(src: &Path, dst: &Path) -> Result<(bool, bool, u64)> {
    use std::os::unix::fs::MetadataExt;
    let same = src.metadata()?.dev() == dst.metadata()?.dev();
    let c = std::ffi::CString::new(dst.as_os_str().as_encoded_bytes())?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: the path is NUL-terminated and the output is read only on success.
    if unsafe { libc::statvfs(c.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let stat = unsafe { stat.assume_init() };
    #[cfg(target_os = "macos")]
    let apfs = {
        let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
        if unsafe { libc::statfs(c.as_ptr(), info.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let info = unsafe { info.assume_init() };
        info.f_fstypename
            .starts_with(&b"apfs\0".map(|b| b as libc::c_char))
    };
    #[cfg(not(target_os = "macos"))]
    let apfs = false;
    Ok((
        same,
        apfs,
        (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64),
    ))
}

#[cfg(not(unix))]
fn volume(_src: &Path, _dst: &Path) -> Result<(bool, bool, u64)> {
    anyhow::bail!("volume estimates need a Unix host")
}

fn delta(same: bool, apfs: bool, output: u64, rewritten: u64) -> u64 {
    if same && apfs {
        rewritten
    } else {
        output
    }
}

pub fn estimate_storage(
    src: &Path,
    out: &Path,
    opts: &StorageOptOptions,
    device_free: Option<u64>,
) -> Result<Value> {
    let src = src.canonicalize()?;
    ensure!(src.is_dir(), "expected game directory");
    let dest = std::path::absolute(out)?;
    let parent = dest
        .ancestors()
        .find(|p| p.is_dir())
        .context("missing destination volume")?;
    let (same, apfs, free) = volume(&src, parent)?;
    let mut dirs = vec![src.clone()];
    let (mut raw, mut optimized, mut rewritten, mut dds, mut images, mut videos) =
        (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    let mut archives = Vec::new();
    let mut buffers = vec![];
    while let Some(dir) = dirs.pop() {
        for item in fs::read_dir(&dir)? {
            let item = item?;
            let file = item.path();
            let ty = item.file_type()?;
            if ty.is_dir() {
                dirs.push(file);
                continue;
            }
            if !ty.is_file() {
                continue;
            }
            let rel = file.strip_prefix(&src)?;
            let len = item.metadata()?.len();
            raw += len;
            if opts.omit(rel) {
                continue;
            }
            let ext = file
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase();
            let mut size = len;
            match ext.as_str() {
                "pak" | "ucas" | "utoc" | "assets" | "vpk" | "rmdblob" | "rmdtoc" | "ba2"
                | "bsa" | "bundle" | "pck" | "arc" | "zip" | "cpk" => {
                    archives.push((len, rel.to_owned()))
                }
                "dds" => {
                    let mut header = vec![];
                    fs::File::open(&file)?.take(148).read_to_end(&mut header)?;
                    if let Some((plan, _, _)) = dds_plan(&header, len as usize, opts.max_tex_dim) {
                        size -= plan.bytes_dropped as u64;
                        rewritten += size;
                    }
                    if opts.max_tex_dim != 0 {
                        buffers.push(len + size);
                    }
                    dds += size;
                }
                "bk2" if opts.hevc_videos => {
                    videos += len;
                    rewritten += len;
                    buffers.push(len * 2);
                }
                "exe" | "dll" => {
                    if let Some(pe) = port_manifest::probe_x64_pe_file(&file) {
                        images += u64::from(pe.size_of_image);
                    }
                }
                _ => {}
            }
            optimized += size;
        }
    }
    archives.sort_unstable_by(|a, b| b.cmp(a));
    buffers.sort_unstable_by(|a, b| b.cmp(a));
    let incremental = delta(same, apfs, optimized, rewritten);
    let extra = if out.extension().is_some_and(|e| e == "ipa") {
        optimized
    } else {
        0
    };
    let peak = incremental + extra;
    Ok(json!({
        "source_bytes":raw,"raw_output_bytes":raw,"optimized_output_bytes":optimized,
        "same_filesystem":same,"apfs_clone_expected":same && apfs,"estimated_stage_delta_bytes":incremental,
        "temporary_overhead_bytes":extra,"peak_additional_bytes":peak,"destination_free_bytes":free,
        "fits_estimate":free>=peak,"fits_full_copy":free>=optimized+extra,
        "device_free_bytes":device_free,"device_fits_payload":device_free.map(|n|n>=optimized),
        "opaque_archives":archives.iter().map(|(bytes,path)|json!({"path":path,"bytes":bytes})).collect::<Vec<_>>(),
        "hevc_candidate_bytes":videos,
        "memory":{"pe_virtual_image_bytes":images,"loose_dds_bytes":dds,
            "estimated_build_media_buffers_bytes":buffers.iter().take(opts.jobs.max(1)).sum::<u64>()},
        "scope":"Regular payload files only. Excludes host, AOT, shader caches, filesystem metadata, codec workspaces and runtime heaps. No savings assumed for HEVC or opaque archives. Cloning may fall back to full copies."
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profiles_and_volume_costs() -> Result<()> {
        assert_eq!(delta(true, true, 100, 5), 5);
        assert_eq!(delta(false, true, 100, 5), 100);
        assert_eq!(delta(true, false, 100, 5), 100);
        let tmp = crate::bundle_common::TempDirGuard::create_unique("storage-plan")?;
        let src = tmp.path().join("payload");
        fs::create_dir_all(src.join("Localization/fr"))?;
        for name in [
            "data.pak",
            "data.ucas",
            "oo2core_9_win64.dll",
            "libzstd.dll",
            "lz4.dll",
            "vc_redist.x64.exe",
            "Localization/fr/game.locres",
        ] {
            fs::write(src.join(name), [1; 32])?;
        }
        let full = StorageOptOptions::ios_profile("full")?;
        assert!(!full.is_enabled());
        for (name, dim, height) in [("balanced", 2048, 1080), ("compact", 1024, 720)] {
            let opts = StorageOptOptions::ios_profile(name)?;
            assert_eq!((opts.max_tex_dim, opts.video_max_height), (dim, height));
            assert!(opts.hevc_videos && !opts.repack_archives);
            let plan = estimate_storage(&src, &tmp.path().join("out/game.ipa"), &opts, Some(1))?;
            assert_eq!(plan["source_bytes"], 224);
            assert_eq!(plan["optimized_output_bytes"], 160);
            assert_eq!(plan["temporary_overhead_bytes"], 160);
            assert_eq!(plan["device_fits_payload"], false);
            assert_eq!(plan["opaque_archives"].as_array().unwrap().len(), 2);
            assert!(plan["destination_free_bytes"].as_u64().unwrap() > 0);
        }
        Ok(())
    }
}
