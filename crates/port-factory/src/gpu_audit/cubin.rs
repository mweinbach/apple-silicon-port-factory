//! CUDA fatbin / PTX-to-MSL scanner and graphics-middleware DLL version
//! inventory (`cubin-audit`).
//!
//! Scans arbitrary DLL/EXE/cubin/fatbin files using `FATBIN_MAGIC` (`0xBA55ED50`)
//! rather than hardcoded filenames, delegating translation and optional Metal
//! compilation to `d3d12_metal::metal::cubin::audit_dll_with_options` on macOS.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use memchr::memmem;

use super::{normalize_error, AuditReport, Bucket, Finding, SectionSummary, Severity};
use crate::json_output::{JsonObj, JsonValue};

const FATBIN_MAGIC_LE: [u8; 4] = 0xBA55_ED50u32.to_le_bytes();
const VS_FIXEDFILEINFO_SIG: [u8; 4] = 0xFEEF_04BDu32.to_le_bytes();

/// Whether to test NAX `matmul2d` emission disabled, enabled, auto, or both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NaxMode {
    #[default]
    Auto,
    Off,
    On,
    Both,
}

impl NaxMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "0" | "off" | "false" | "no" => Some(Self::Off),
            "1" | "on" | "true" | "yes" => Some(Self::On),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    pub fn overrides(self) -> &'static [(Option<bool>, &'static str)] {
        match self {
            Self::Auto => &[(None, "auto")],
            Self::Off => &[(Some(false), "nax=0")],
            Self::On => &[(Some(true), "nax=1")],
            Self::Both => &[(Some(false), "nax=0"), (Some(true), "nax=1")],
        }
    }
}

#[derive(Debug, Clone)]
pub struct CubinAuditOptions {
    pub compile: bool,
    pub nax: NaxMode,
    pub max_samples: usize,
}

impl Default for CubinAuditOptions {
    fn default() -> Self {
        Self {
            compile: true,
            nax: NaxMode::Auto,
            max_samples: 8,
        }
    }
}

/// Extract PE `FileVersion` (`a.b.c.d`) from a validated `VS_FIXEDFILEINFO`
/// resource block (`dwSignature == 0xFEEF04BD`, `dwStrucVersion == 0x00010000`,
/// `dwFileType <= 7`), if present.
pub fn extract_pe_file_version(bytes: &[u8]) -> Option<String> {
    for pos in memmem::find_iter(bytes, &VS_FIXEDFILEINFO_SIG) {
        let Some(hdr) = bytes.get(pos..pos + 52) else {
            continue;
        };
        let struc_ver = u32::from_le_bytes(hdr[4..8].try_into().ok()?);
        let file_type = u32::from_le_bytes(hdr[36..40].try_into().ok()?);
        if struc_ver != 0x0001_0000 || file_type > 7 {
            continue;
        }
        let ms = u32::from_le_bytes(hdr[8..12].try_into().ok()?);
        let ls = u32::from_le_bytes(hdr[12..16].try_into().ok()?);
        let (v0, v1, v2, v3) = (ms >> 16, ms & 0xFFFF, ls >> 16, ls & 0xFFFF);
        if v0 == 0 && v1 == 0 && v2 == 0 && v3 == 0 {
            continue;
        }
        return Some(format!("{v0}.{v1}.{v2}.{v3}"));
    }
    None
}

fn is_gfx_middleware_name(lower: &str) -> bool {
    lower.starts_with("nvngx_")
        || lower.starts_with("sl.")
        || lower.starts_with("libxess")
        || lower.starts_with("amd_fidelityfx")
        || lower.starts_with("ffx_")
        || lower.starts_with("d3d12")
        || lower.starts_with("d3dcompiler")
        || lower.starts_with("dxcompiler")
        || lower.starts_with("dxil.")
        || lower.starts_with("dstorage")
        || lower.starts_with("directml")
        || lower.starts_with("nrd")
        || lower.starts_with("nri")
        || lower.starts_with("amd_ags")
        || lower.starts_with("atiadl")
        || lower.starts_with("nvapi")
        || lower.starts_with("gfxreconstruct")
        || lower.starts_with("renderdoc")
        || lower.starts_with("igxe")
        || lower == "vulkan-1.dll"
}

fn collect_candidate_files(targets: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for t in targets {
        if t.is_file() {
            out.push(t.clone());
        } else if t.is_dir() {
            let mut stack = vec![(t.clone(), 0usize)];
            while let Some((dir, depth)) = stack.pop() {
                if depth > 6 {
                    continue;
                }
                let Ok(rd) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in rd.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        stack.push((p, depth + 1));
                    } else if p.is_file() {
                        let ext = p
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(|s| s.to_ascii_lowercase())
                            .unwrap_or_default();
                        if matches!(ext.as_str(), "dll" | "exe" | "cubin" | "fatbin") {
                            out.push(p);
                        }
                    }
                }
            }
        } else {
            anyhow::bail!("path does not exist: {}", t.display());
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

fn file_contains_fatbin(path: &Path) -> Result<(bool, Option<String>)> {
    let bytes = std::fs::read(path)?;
    let has_fb = memmem::find(&bytes, &FATBIN_MAGIC_LE).is_some();
    let ver = extract_pe_file_version(&bytes);
    Ok((has_fb, ver))
}

pub fn audit_cubins(targets: &[PathBuf], opts: &CubinAuditOptions) -> Result<AuditReport> {
    let files = collect_candidate_files(targets)?;
    let mut report = AuditReport::default();
    let mut fatbin_files: Vec<(PathBuf, Option<String>)> = Vec::new();
    let mut middleware: Vec<String> = Vec::new();

    for f in &files {
        let fname = f
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        let lower = fname.to_ascii_lowercase();
        let is_mw = is_gfx_middleware_name(&lower);
        let is_raw = lower.ends_with(".cubin") || lower.ends_with(".fatbin");
        // Skip huge (> 1 GiB) executables unless explicitly named or middleware.
        let size = std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
        if size > 1024 * 1024 * 1024 && !is_mw && !is_raw && targets.iter().all(|t| t != f) {
            continue;
        }
        let Ok((has_fb, ver)) = file_contains_fatbin(f) else {
            continue;
        };
        if is_mw {
            let label = match &ver {
                Some(v) => format!("{fname} ({v})"),
                None => fname.clone(),
            };
            middleware.push(label);
        }
        if has_fb || is_raw {
            fatbin_files.push((f.clone(), ver));
        }
    }

    if !middleware.is_empty() {
        report.findings.push(Finding {
            id: "graphics_middleware_inventory".into(),
            severity: Severity::Info,
            category: "cubin",
            title: "Graphics / upscaler middleware binaries".into(),
            count: middleware.len() as u64,
            mitigated: false,
            detail: "Detected graphics, shader-compiler, or upscaler DLLs (with PE FileVersion when present)".into(),
            samples: middleware.clone(),
            hint: None,
        });
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = opts;
        let mut metrics = BTreeMap::new();
        metrics.insert("files_scanned".into(), JsonValue::UInt(files.len() as u64));
        metrics.insert(
            "fatbin_files".into(),
            JsonValue::UInt(fatbin_files.len() as u64),
        );
        report.sections.push(SectionSummary {
            name: "cubin-audit",
            headline: format!(
                "{} file(s) scanned, {} contain CUDA fatbins (PTX-to-MSL audit requires macOS)",
                files.len(),
                fatbin_files.len()
            ),
            metrics,
        });
        report.notes.push(
            "cubin-audit translation and Metal compilation are only supported on macOS hosts".into(),
        );
        return Ok(report);
    }

    #[cfg(target_os = "macos")]
    {
        use d3d12_metal::metal::cubin::{audit_dll_with_options, CubinAuditOptions as InnerOpts};

        let mut total_fatbins = 0usize;
        let mut total_entries = 0usize;
        let mut total_translated = 0usize;
        let mut total_compiled = 0usize;
        let mut total_failures = 0usize;
        let mut zstd_entries = 0usize;
        let mut per_file_json = Vec::new();
        let mut fail_buckets: BTreeMap<String, Bucket> = BTreeMap::new();

        for (file, ver) in &fatbin_files {
            let fname = file
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            let display_name = match ver {
                Some(v) => format!("{fname} ({v})"),
                None => fname.to_string(),
            };
            for &(nax_override, mode_tag) in opts.nax.overrides() {
                let inner = InnerOpts {
                    compile: opts.compile,
                    nax: nax_override,
                    fp8_nax: None,
                };
                match audit_dll_with_options(file, &inner) {
                    Ok(rep) => {
                        total_fatbins += rep.fatbins;
                        total_entries += rep.entries_total;
                        total_translated += rep.translated_ok;
                        total_compiled += rep.compiled_ok;
                        total_failures += rep.failures.len();
                        zstd_entries += rep.compressions.get("zstd").copied().unwrap_or(0);

                        for err in &rep.failures {
                            let reason = normalize_error(
                                err.rsplit_once(": ").map_or(err.as_str(), |(_, tail)| tail),
                            );
                            fail_buckets
                                .entry(format!("[{mode_tag}] {reason}"))
                                .or_default()
                                .record(opts.max_samples, || format!("{display_name}: {err}"));
                        }

                        let archs: Vec<String> = rep
                            .archs
                            .iter()
                            .map(|(a, c)| format!("sm_{a}:{c}"))
                            .collect();
                        let ptx_vers: Vec<String> = rep
                            .ptx_versions
                            .iter()
                            .map(|(v, c)| format!("{v}:{c}"))
                            .collect();
                        let comps: Vec<String> = rep
                            .compressions
                            .iter()
                            .map(|(k, c)| format!("{k}:{c}"))
                            .collect();

                        per_file_json.push(
                            JsonObj::new()
                                .str("file", &display_name)
                                .str("mode", mode_tag)
                                .bool("use_nax_mma", rep.use_nax_mma)
                                .usize("fatbins", rep.fatbins)
                                .usize("entries", rep.entries_total)
                                .usize("translated_ok", rep.translated_ok)
                                .usize("compiled_ok", rep.compiled_ok)
                                .usize("nax_mma_entries", rep.nax_mma_entries)
                                .usize("failures", rep.failures.len())
                                .str_array("archs", archs.iter().map(String::as_str))
                                .str_array("ptx_versions", ptx_vers.iter().map(String::as_str))
                                .str_array("compressions", comps.iter().map(String::as_str))
                                .build(),
                        );

                        if rep.fatbins > 0 && rep.entries_total == 0 && rep.failures.is_empty() {
                            report.findings.push(Finding {
                                id: "cubin_no_ptx_entries".into(),
                                severity: Severity::Warn,
                                category: "cubin",
                                title: "Fatbin contains no extractable PTX".into(),
                                count: rep.fatbins as u64,
                                mitigated: false,
                                detail: format!(
                                    "{display_name} [{mode_tag}] has {} fatbin(s) with 0 PTX kernels (SASS-only or stripped)",
                                    rep.fatbins
                                ),
                                samples: vec![display_name.clone()],
                                hint: None,
                            });
                        } else {
                            report.notes.push(format!(
                                "{display_name} [{mode_tag}]: fatbins={} entries={} translated={}/{} compiled={}/{} nax_mma={} archs=[{}] ptx=[{}] comp=[{}] failures={}",
                                rep.fatbins,
                                rep.entries_total,
                                rep.translated_ok,
                                rep.entries_total,
                                if opts.compile { rep.compiled_ok.to_string() } else { "-".into() },
                                rep.entries_total,
                                rep.nax_mma_entries,
                                archs.join(","),
                                ptx_vers.join(","),
                                comps.join(","),
                                rep.failures.len(),
                            ));
                        }
                    }
                    Err(e) => {
                        total_failures += 1;
                        fail_buckets
                            .entry(format!("[{mode_tag}] read/audit error"))
                            .or_default()
                            .record(opts.max_samples, || format!("{display_name}: {e}"));
                    }
                }
            }
        }

        if zstd_entries > 0 {
            report.findings.push(Finding {
                id: "cubin_zstd_fatbin".into(),
                severity: Severity::Info,
                category: "cubin",
                title: "Zstandard-compressed CUDA fatbin payloads".into(),
                count: zstd_entries as u64,
                mitigated: true,
                detail: "CUDA 13+ / PTX 9.x Zstd fatbin entries detected (supported via vendored zstd-sys)".into(),
                samples: Vec::new(),
                hint: None,
            });
        }

        if !fail_buckets.is_empty() {
            let mut ranked: Vec<(String, Bucket)> = fail_buckets.into_iter().collect();
            ranked.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(&b.0)));
            let mut samples = Vec::new();
            for (reason, b) in ranked.iter().take(opts.max_samples) {
                let first = b.samples.first().map(String::as_str).unwrap_or("");
                samples.push(format!("x{}: {reason} (e.g. {first})", b.count));
            }
            report.findings.push(Finding {
                id: "cubin_entry_failure".into(),
                severity: Severity::Error,
                category: "cubin",
                title: "PTX-to-MSL cubin translation/compile failures".into(),
                count: total_failures as u64,
                mitigated: false,
                detail: format!(
                    "{total_failures} failure(s) across {} unique reason(s)",
                    ranked.len()
                ),
                samples,
                hint: Some("If failures only appear with `nax=1`, retry with `PORT_CUBIN_NAX=0`.".into()),
            });
        }

        let mut metrics = BTreeMap::new();
        metrics.insert("files_scanned".into(), JsonValue::UInt(files.len() as u64));
        metrics.insert(
            "fatbin_files".into(),
            JsonValue::UInt(fatbin_files.len() as u64),
        );
        metrics.insert("fatbins".into(), JsonValue::UInt(total_fatbins as u64));
        metrics.insert("entries".into(), JsonValue::UInt(total_entries as u64));
        metrics.insert(
            "translated_ok".into(),
            JsonValue::UInt(total_translated as u64),
        );
        metrics.insert("compiled_ok".into(), JsonValue::UInt(total_compiled as u64));
        metrics.insert("compile_enabled".into(), JsonValue::Bool(opts.compile));
        metrics.insert("failures".into(), JsonValue::UInt(total_failures as u64));
        metrics.insert("results".into(), JsonValue::Array(per_file_json));

        report.sections.push(SectionSummary {
            name: "cubin-audit",
            headline: format!(
                "{} file(s) scanned, {} with CUDA fatbins ({} total fatbins, {} entries, {}/{} translated, {} compiled, {} failures)",
                files.len(),
                fatbin_files.len(),
                total_fatbins,
                total_entries,
                total_translated,
                total_entries,
                if opts.compile { format!("{total_compiled}/{total_entries}") } else { "skipped".into() },
                total_failures,
            ),
            metrics,
        });
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_pe_file_version_from_fixed_file_info() {
        let mut blob = vec![0u8; 80];
        // Bogus earlier signature with wrong dwStrucVersion must be skipped.
        blob[4..8].copy_from_slice(&VS_FIXEDFILEINFO_SIG);
        blob[8..12].copy_from_slice(&0xdead_beefu32.to_le_bytes());
        // Valid 52-byte VS_FIXEDFILEINFO starting at offset 20.
        blob[20..24].copy_from_slice(&VS_FIXEDFILEINFO_SIG);
        blob[24..28].copy_from_slice(&0x0001_0000u32.to_le_bytes()); // dwStrucVersion
        let ms = (310u32 << 16) | 7u32;
        let ls = (0u32 << 16) | 1u32;
        blob[28..32].copy_from_slice(&ms.to_le_bytes());
        blob[32..36].copy_from_slice(&ls.to_le_bytes());
        blob[56..60].copy_from_slice(&2u32.to_le_bytes()); // VFT_DLL
        assert_eq!(extract_pe_file_version(&blob).as_deref(), Some("310.7.0.1"));
        assert_eq!(extract_pe_file_version(&[0u8; 64]), None);
    }
}
