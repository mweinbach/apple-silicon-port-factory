//! Combined static and runtime ARM64 AOT coverage reporting for any Windows x86-64
//! executable or game install (`cargo opsdb -- aot-coverage`).
//!
//! Static analysis scans `.pdata` / executable sections of one or more PE32+ binaries and
//! reports per-module catalog mapping (`OPS_CATALOG`) and, on Apple Silicon macOS, live
//! `x86_runtime::emu::instruction_lowering` (`Arm64` vs non-Arm64 residuals) grouped by
//! `(mnemonic, code_form)` with sample `module+0xRVA` sites.
//!
//! Runtime analysis parses `port-runner --report-json`, optional `--frame-breakdown` JSON,
//! and optional `--aot-dir` cache/callback profile metadata to report overall runtime AOT-hit
//! percentage, per-module fallback/JIT-compile residuals, and exact residual sites with reasons.

use crate::json_output::{parse_json, JsonObj, JsonValue};
use crate::ops_db::{classify_instruction, TranslationTier};
use crate::scanner::collect_pe_files;
use anyhow::{bail, Context, Result};
use iced_x86::{Decoder, DecoderOptions, Mnemonic};
use pe_image::Pe;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

/// Options controlling `aot-coverage` analysis.
#[derive(Debug, Clone, Default)]
pub struct AotCoverageOptions {
    pub inputs: Vec<PathBuf>,
    pub only_substr: Option<String>,
    pub report_json: Option<PathBuf>,
    pub frame_breakdown: Option<PathBuf>,
    pub aot_dir: Option<PathBuf>,
    pub max_residuals: usize,
}

/// Per-PE static AOT coverage metrics.
#[derive(Debug, Clone)]
pub struct ModuleStaticCoverage {
    pub module: String,
    pub path: String,
    pub is_dll: bool,
    pub functions_count: usize,
    pub total_instructions: u64,
    pub trap_boundary_instructions: u64,
    pub active_instructions: u64,
    pub catalog_mapped_instructions: u64,
    pub catalog_unmapped_instructions: u64,
    pub arm64_lowered_instructions: Option<u64>,
    pub non_arm64_instructions: Option<u64>,
    pub unread_ranges: u64,
    pub unread_range_samples: Vec<String>,
}

impl ModuleStaticCoverage {
    pub fn catalog_mapped_pct(&self) -> f64 {
        if self.active_instructions == 0 && self.unread_ranges > 0 {
            0.0
        } else {
            pct(self.catalog_mapped_instructions, self.active_instructions)
        }
    }

    pub fn arm64_lowered_pct(&self) -> Option<f64> {
        if self.active_instructions == 0 && self.unread_ranges > 0 {
            self.arm64_lowered_instructions.map(|_| 0.0)
        } else {
            self.arm64_lowered_instructions
                .map(|n| pct(n, self.active_instructions))
        }
    }

    pub fn residual_count(&self) -> u64 {
        self.catalog_unmapped_instructions
            .max(self.non_arm64_instructions.unwrap_or(0))
            .max(self.unread_ranges)
    }
}

/// Grouped static residual instruction family (catalog-unmapped and/or non-Arm64 lowering).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticResidualGroup {
    pub mnemonic: String,
    pub code_form: String,
    pub catalog_tier: &'static str,
    pub lowering_tier: &'static str,
    pub count: u64,
    pub sample_sites: Vec<String>,
}

/// Aggregate static coverage report across all scanned PEs.
#[derive(Debug, Clone)]
pub struct StaticCoverageReport {
    pub has_lowering_check: bool,
    pub modules: Vec<ModuleStaticCoverage>,
    pub skipped: Vec<(String, String)>,
    pub total_instructions: u64,
    pub trap_boundary_instructions: u64,
    pub active_instructions: u64,
    pub catalog_mapped_instructions: u64,
    pub catalog_unmapped_instructions: u64,
    pub arm64_lowered_instructions: Option<u64>,
    pub non_arm64_instructions: Option<u64>,
    pub unread_ranges: u64,
    pub unread_range_samples: Vec<String>,
    pub residuals: Vec<StaticResidualGroup>,
}

impl StaticCoverageReport {
    pub fn catalog_mapped_pct(&self) -> f64 {
        if self.active_instructions == 0 && self.has_incomplete_scan() {
            0.0
        } else {
            pct(self.catalog_mapped_instructions, self.active_instructions)
        }
    }

    pub fn arm64_lowered_pct(&self) -> Option<f64> {
        if self.active_instructions == 0 && self.has_incomplete_scan() {
            self.arm64_lowered_instructions.map(|_| 0.0)
        } else {
            self.arm64_lowered_instructions
                .map(|n| pct(n, self.active_instructions))
        }
    }

    pub fn has_incomplete_scan(&self) -> bool {
        self.unread_ranges > 0 || !self.skipped.is_empty()
    }

    pub fn has_catalog_gaps(&self) -> bool {
        self.catalog_unmapped_instructions > 0
    }

    pub fn has_lowering_gaps(&self) -> bool {
        self.non_arm64_instructions.unwrap_or(0) > 0
    }

    pub fn has_gaps(&self) -> bool {
        self.has_catalog_gaps() || self.has_incomplete_scan()
    }
}

/// One runtime interpreter fallback site from `port-runner --report-json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeFallbackSite {
    pub location: String,
    pub module: String,
    pub ip: u64,
    pub kind: String,
    pub mnemonic: String,
    pub count: u64,
}

/// One runtime JIT compilation site from `port-runner --report-json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeJitSite {
    pub location: String,
    pub module: String,
    pub ip: u64,
    pub reason: String,
    pub count: u64,
}

/// Per-module rollup of runtime fallback and JIT-compile residuals.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeModuleResiduals {
    pub module: String,
    pub fallback_steps: u64,
    pub fallback_sites: usize,
    pub jit_compiles: u64,
    pub jit_compile_sites: usize,
    pub reasons: BTreeMap<String, u64>,
}

/// Parsed runtime AOT report (`port-runner --report-json`).
#[derive(Debug, Clone)]
pub struct RuntimeReportSummary {
    pub path: String,
    pub exe: String,
    pub manifest: String,
    pub exit_kind: String,
    pub exit_code: i64,
    pub frames_presented: u64,
    pub elapsed_ms: u64,
    pub exec_mode: String,
    pub aot_active: bool,
    pub aot_kills: u64,
    pub aot_revived: u64,
    pub decoded_interp_blocks: u64,
    pub jit_blocks_compiled: u64,
    pub strict_mode: String,
    pub aot_insns: u64,
    pub runtime_jit_insns: u64,
    pub runtime_jit_compiles: u64,
    pub interp_fast_steps: u64,
    pub interp_generic_steps: u64,
    pub interp_mmx_steps: u64,
    pub interp_trap_steps: u64,
    pub soft_fp_steps: u64,
    pub total_fallbacks: u64,
    pub runtime_jit_reasons: Vec<(String, u64)>,
    pub top_mnemonics: Vec<(String, u64)>,
    pub top_sites: Vec<RuntimeFallbackSite>,
    pub top_jit_compiles: Vec<RuntimeJitSite>,
    pub by_module: Vec<RuntimeModuleResiduals>,
    /// True when `top_sites` or `top_jit_compiles` was truncated by the producer's top-N cap,
    /// making `by_module` a sampled lower bound rather than a complete per-module total.
    pub by_module_is_sampled: bool,
    pub sampled_fallback_steps: u64,
    pub unattributed_fallback_steps: u64,
    pub sampled_jit_compiles: u64,
    pub unattributed_jit_compiles: u64,
}

impl RuntimeReportSummary {
    pub fn total_interp_steps(&self) -> u64 {
        self.interp_fast_steps
            .saturating_add(self.interp_generic_steps)
            .saturating_add(self.interp_mmx_steps)
            .saturating_add(self.interp_trap_steps)
            .saturating_add(self.soft_fp_steps)
    }

    pub fn non_aot_insns(&self) -> u64 {
        self.runtime_jit_insns
            .saturating_add(self.total_interp_steps())
    }

    pub fn total_executed_insns(&self) -> u64 {
        self.aot_insns.saturating_add(self.non_aot_insns())
    }

    pub fn has_executed_instructions(&self) -> bool {
        self.total_executed_insns() > 0
    }

    pub fn runtime_aot_hit_pct(&self) -> f64 {
        if !self.has_executed_instructions() {
            0.0
        } else {
            pct(self.aot_insns, self.total_executed_insns())
        }
    }

    pub fn has_gaps(&self) -> bool {
        !self.has_executed_instructions()
            || self.non_aot_insns() > 0
            || self.runtime_jit_compiles > 0
            || self.total_fallbacks > 0
            || self.aot_kills > 0
    }
}

/// Parsed steady-state window AOT metrics from `port-runner --frame-breakdown`.
#[derive(Debug, Clone)]
pub struct FrameBreakdownAotSummary {
    pub path: String,
    pub first_frame: u64,
    pub last_frame: u64,
    pub frame_count: u64,
    pub fps: f64,
    pub aot_insns: u64,
    pub runtime_jit_insns: u64,
    pub aot_hit_pct: f64,
    pub aot_misses: u64,
    pub jit_compiles: u64,
    pub jit_compile_ms_total: f64,
    pub jit_compile_max_frame_ms: f64,
    pub aot_kills: u64,
    pub interp_fast_steps: u64,
    pub interp_generic_steps: u64,
}

impl FrameBreakdownAotSummary {
    pub fn total_executed_insns(&self) -> u64 {
        self.aot_insns
            .saturating_add(self.runtime_jit_insns)
            .saturating_add(self.interp_fast_steps)
            .saturating_add(self.interp_generic_steps)
    }

    pub fn has_executed_instructions(&self) -> bool {
        self.frame_count > 0 && self.total_executed_insns() > 0
    }

    pub fn has_gaps(&self) -> bool {
        !self.has_executed_instructions()
            || self.runtime_jit_insns > 0
            || self.aot_misses > 0
            || self.jit_compiles > 0
            || self.aot_kills > 0
            || self.interp_fast_steps > 0
            || self.interp_generic_steps > 0
    }
}

/// Per-module callback / runtime-profile summary from `<aot-dir>/callbacks/*.tsv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallbackProfileModule {
    pub module: String,
    pub total_entries: usize,
    pub by_kind: BTreeMap<String, usize>,
}

/// Summary of an on-disk `.aot` cache directory (`--aot-dir`).
#[derive(Debug, Clone)]
pub struct AotCacheSummary {
    pub dir: String,
    pub aot_files: usize,
    pub total_aot_bytes: u64,
    pub modules_cached: Vec<(String, u64)>,
    pub callback_profiles: Vec<CallbackProfileModule>,
    pub total_callback_entries: usize,
}

/// Combined static + runtime AOT coverage report.
#[derive(Debug, Clone)]
pub struct AotCoverageReport {
    pub static_cov: Option<StaticCoverageReport>,
    pub runtime_report: Option<RuntimeReportSummary>,
    pub frame_breakdown: Option<FrameBreakdownAotSummary>,
    pub aot_cache: Option<AotCacheSummary>,
    pub max_residuals: usize,
}

impl AotCoverageReport {
    pub fn has_incomplete_scan(&self) -> bool {
        self.static_cov
            .as_ref()
            .is_some_and(|s| s.has_incomplete_scan())
    }

    pub fn has_catalog_gaps(&self) -> bool {
        self.static_cov.as_ref().is_some_and(|s| s.has_catalog_gaps())
    }

    pub fn has_lowering_check_unavailable(&self) -> bool {
        self.static_cov
            .as_ref()
            .is_some_and(|s| !s.has_lowering_check)
    }

    pub fn has_lowering_gaps(&self) -> bool {
        self.static_cov.as_ref().is_some_and(|s| s.has_lowering_gaps())
    }

    pub fn has_unexecuted_runtime(&self) -> bool {
        self.runtime_report
            .as_ref()
            .is_some_and(|r| !r.has_executed_instructions())
            || self
                .frame_breakdown
                .as_ref()
                .is_some_and(|f| !f.has_executed_instructions())
    }

    pub fn has_runtime_gaps(&self) -> bool {
        self.runtime_report.as_ref().is_some_and(|r| r.has_gaps())
            || self.frame_breakdown.as_ref().is_some_and(|f| f.has_gaps())
    }

    /// True if any static scan is incomplete, any static catalog-unmapped instruction exists,
    /// or any runtime non-AOT fallback/JIT compile exists.
    pub fn has_gaps(&self) -> bool {
        self.has_incomplete_scan() || self.has_catalog_gaps() || self.has_runtime_gaps()
    }

    /// True if [`Self::has_gaps`] is true, any linear-`.pdata` non-Arm64 lowering form exists,
    /// OR static analysis ran on a host where ARM64 lowering checks are unavailable.
    pub fn has_strict_arm64_gaps(&self) -> bool {
        self.has_gaps() || self.has_lowering_gaps() || self.has_lowering_check_unavailable()
    }
}

#[inline]
fn pct(num: u64, den: u64) -> f64 {
    if den == 0 {
        100.0
    } else {
        (num as f64 * 100.0) / (den as f64)
    }
}

/// Run combined static and/or runtime AOT coverage analysis.
pub fn analyze_aot_coverage(opts: &AotCoverageOptions) -> Result<AotCoverageReport> {
    if opts.inputs.is_empty()
        && opts.report_json.is_none()
        && opts.frame_breakdown.is_none()
        && opts.aot_dir.is_none()
    {
        bail!(
            "aot-coverage requires at least one PE/game directory or one of --report-json / --frame-breakdown / --aot-dir"
        );
    }

    let static_cov = if !opts.inputs.is_empty() {
        Some(analyze_static_paths(&opts.inputs, opts.only_substr.as_deref())?)
    } else {
        None
    };

    let runtime_report = match opts.report_json.as_ref() {
        Some(path) => Some(parse_runtime_report_file(path)?),
        None => None,
    };

    let frame_breakdown = match opts.frame_breakdown.as_ref() {
        Some(path) => Some(parse_frame_breakdown_file(path)?),
        None => None,
    };

    let aot_cache = match opts.aot_dir.as_ref() {
        Some(dir) => Some(scan_aot_cache_dir(dir)?),
        None => None,
    };

    Ok(AotCoverageReport {
        static_cov,
        runtime_report,
        frame_breakdown,
        aot_cache,
        max_residuals: if opts.max_residuals == 0 {
            32
        } else {
            opts.max_residuals
        },
    })
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ResidualKey {
    mnemonic: String,
    code_form: String,
    catalog_tier: &'static str,
    lowering_tier: &'static str,
}

#[derive(Default)]
struct ResidualAcc {
    count: u64,
    sample_sites: Vec<String>,
}

const MAX_SAMPLE_SITES_PER_GROUP: usize = 4;

fn analyze_static_paths(paths: &[PathBuf], only_substr: Option<&str>) -> Result<StaticCoverageReport> {
    let mut files = Vec::new();
    for p in paths {
        files.extend(collect_pe_files(p)?);
    }
    if let Some(sub) = only_substr {
        let needle = sub.to_ascii_lowercase();
        files.retain(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase().contains(&needle))
                .unwrap_or(false)
        });
    }
    if files.is_empty() {
        bail!(
            "no valid x86-64 PE32+ binaries (.exe/.dll/.pyd/.node/.ocx) found in {paths:?}"
        );
    }

    let mut modules = Vec::new();
    let mut skipped = Vec::new();
    let mut residuals: BTreeMap<ResidualKey, ResidualAcc> = BTreeMap::new();

    for f in &files {
        let name = f
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| f.display().to_string());
        match fs::read(f)
            .with_context(|| format!("read {}", f.display()))
            .and_then(|data| scan_pe_static_coverage(&name, &f.display().to_string(), &data, &mut residuals))
        {
            Ok(m) => modules.push(m),
            Err(e) => skipped.push((f.display().to_string(), format!("{e:#}"))),
        }
    }

    modules.sort_by(|a, b| {
        b.unread_ranges
            .cmp(&a.unread_ranges)
            .then_with(|| b.catalog_unmapped_instructions.cmp(&a.catalog_unmapped_instructions))
            .then_with(|| b.non_arm64_instructions.unwrap_or(0).cmp(&a.non_arm64_instructions.unwrap_or(0)))
            .then_with(|| b.active_instructions.cmp(&a.active_instructions))
            .then_with(|| a.module.cmp(&b.module))
    });

    let has_lowering_check = cfg!(all(target_arch = "aarch64", target_os = "macos"));
    let total_instructions: u64 = modules.iter().map(|m| m.total_instructions).sum();
    let trap_boundary_instructions: u64 = modules.iter().map(|m| m.trap_boundary_instructions).sum();
    let active_instructions: u64 = modules.iter().map(|m| m.active_instructions).sum();
    let catalog_mapped_instructions: u64 = modules.iter().map(|m| m.catalog_mapped_instructions).sum();
    let catalog_unmapped_instructions: u64 = modules.iter().map(|m| m.catalog_unmapped_instructions).sum();
    let unread_ranges: u64 = modules.iter().map(|m| m.unread_ranges).sum();
    let mut unread_range_samples = Vec::new();
    for m in &modules {
        for s in &m.unread_range_samples {
            if unread_range_samples.len() >= MAX_SAMPLE_SITES_PER_GROUP * 2 {
                break;
            }
            unread_range_samples.push(s.clone());
        }
    }
    let arm64_lowered_instructions = has_lowering_check.then(|| {
        modules
            .iter()
            .map(|m| m.arm64_lowered_instructions.unwrap_or(0))
            .sum()
    });
    let non_arm64_instructions = has_lowering_check.then(|| {
        modules
            .iter()
            .map(|m| m.non_arm64_instructions.unwrap_or(0))
            .sum()
    });

    let mut residual_list: Vec<StaticResidualGroup> = residuals
        .into_iter()
        .map(|(k, v)| StaticResidualGroup {
            mnemonic: k.mnemonic,
            code_form: k.code_form,
            catalog_tier: k.catalog_tier,
            lowering_tier: k.lowering_tier,
            count: v.count,
            sample_sites: v.sample_sites,
        })
        .collect();
    let is_cat_unmapped = |t: &str| t != "JIT_ARM64" && t != "FAST_INTERP";
    residual_list.sort_by(|a, b| {
        is_cat_unmapped(b.catalog_tier)
            .cmp(&is_cat_unmapped(a.catalog_tier))
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| a.mnemonic.cmp(&b.mnemonic))
            .then_with(|| a.code_form.cmp(&b.code_form))
    });

    Ok(StaticCoverageReport {
        has_lowering_check,
        modules,
        skipped,
        total_instructions,
        trap_boundary_instructions,
        active_instructions,
        catalog_mapped_instructions,
        catalog_unmapped_instructions,
        arm64_lowered_instructions,
        non_arm64_instructions,
        unread_ranges,
        unread_range_samples,
        residuals: residual_list,
    })
}

/// Scan a single PE32+ byte buffer for static AOT coverage and record any residual sites.
pub fn scan_pe_static_coverage_bytes(
    module: &str,
    data: &[u8],
) -> Result<(ModuleStaticCoverage, Vec<StaticResidualGroup>)> {
    let mut residuals = BTreeMap::new();
    let cov = scan_pe_static_coverage(module, module, data, &mut residuals)?;
    let mut list: Vec<StaticResidualGroup> = residuals
        .into_iter()
        .map(|(k, v)| StaticResidualGroup {
            mnemonic: k.mnemonic,
            code_form: k.code_form,
            catalog_tier: k.catalog_tier,
            lowering_tier: k.lowering_tier,
            count: v.count,
            sample_sites: v.sample_sites,
        })
        .collect();
    let is_cat_unmapped = |t: &str| t != "JIT_ARM64" && t != "FAST_INTERP";
    list.sort_by(|a, b| {
        is_cat_unmapped(b.catalog_tier)
            .cmp(&is_cat_unmapped(a.catalog_tier))
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| a.mnemonic.cmp(&b.mnemonic))
            .then_with(|| a.code_form.cmp(&b.code_form))
    });
    Ok((cov, list))
}

fn scan_pe_static_coverage(
    module: &str,
    path: &str,
    data: &[u8],
    residuals: &mut BTreeMap<ResidualKey, ResidualAcc>,
) -> Result<ModuleStaticCoverage> {
    let pe = Pe::parse(data).with_context(|| format!("parse PE {module}"))?;
    let image_base = pe.headers.image_base;
    let pdata = pe
        .runtime_functions()
        .with_context(|| format!("parse .pdata of {module}"))?;

    let mut ranges: Vec<(u32, u32)> = Vec::new();
    let mut unread_ranges = 0u64;
    let mut unread_range_samples: Vec<String> = Vec::new();
    if !pdata.is_empty() {
        for rf in &pdata {
            if rf.end_rva > rf.begin_rva {
                ranges.push((rf.begin_rva, rf.end_rva));
            } else if rf.begin_rva > rf.end_rva {
                unread_ranges += 1;
                if unread_range_samples.len() < MAX_SAMPLE_SITES_PER_GROUP {
                    unread_range_samples.push(format!(
                        "{module}+0x{:x}..0x{:x} (invalid .pdata range)",
                        rf.begin_rva, rf.end_rva
                    ));
                }
            }
        }
        ranges.sort_unstable_by_key(|&(b, _)| b);
    } else {
        for sec in &pe.sections {
            if sec.is_exec() && sec.raw_size > 0 {
                ranges.push((sec.rva, sec.rva + sec.raw_size.min(sec.mem_size())));
            }
        }
    }

    let has_lowering_check = cfg!(all(target_arch = "aarch64", target_os = "macos"));
    let mut total_instructions = 0u64;
    let mut trap_boundary_instructions = 0u64;
    let mut catalog_mapped_instructions = 0u64;
    let mut catalog_unmapped_instructions = 0u64;
    let mut arm64_lowered_instructions = 0u64;
    let mut non_arm64_instructions = 0u64;

    let mut last_end = 0u32;
    for (begin_rva, end_rva) in ranges {
        let start = begin_rva.max(last_end);
        if end_rva <= start {
            continue;
        }
        last_end = end_rva;
        let len = (end_rva - start) as usize;
        let bytes = match pe.bytes_at(start, len) {
            Ok(b) => b,
            Err(e) => {
                unread_ranges += 1;
                if unread_range_samples.len() < MAX_SAMPLE_SITES_PER_GROUP {
                    unread_range_samples.push(format!("{module}+0x{start:x}..0x{end_rva:x} ({e})"));
                }
                continue;
            }
        };

        let mut dec = Decoder::with_ip(64, bytes, image_base + start as u64, DecoderOptions::NONE);
        while dec.can_decode() {
            let ins = dec.decode();
            if ins.is_invalid() || ins.mnemonic() == Mnemonic::INVALID {
                continue;
            }
            total_instructions += 1;

            let (cat_tier, is_cat_trap, is_cat_mapped) = match classify_instruction(&ins) {
                Some(rec) => match rec.tier {
                    TranslationTier::JitArm64 => ("JIT_ARM64", false, true),
                    TranslationTier::FastInterp => ("FAST_INTERP", false, true),
                    TranslationTier::GenericInterp => ("GENERIC_INTERP", false, false),
                    TranslationTier::TrapOrBoundary => ("TRAP_BOUNDARY", true, false),
                },
                None => ("UNMAPPED", false, false),
            };

            let (low_tier, is_low_trap, is_low_arm64) = classify_lowering(&ins);

            let is_trap = is_cat_trap || is_low_trap;
            if is_trap {
                trap_boundary_instructions += 1;
                continue;
            }

            if is_cat_mapped {
                catalog_mapped_instructions += 1;
            } else {
                catalog_unmapped_instructions += 1;
            }

            if has_lowering_check {
                if is_low_arm64 {
                    arm64_lowered_instructions += 1;
                } else {
                    non_arm64_instructions += 1;
                }
            }

            if !is_cat_mapped || (has_lowering_check && !is_low_arm64) {
                let rva = ins.ip().wrapping_sub(image_base) as u32;
                let key = ResidualKey {
                    mnemonic: format!("{:?}", ins.mnemonic()).to_ascii_lowercase(),
                    code_form: format!("{:?}", ins.code()),
                    catalog_tier: cat_tier,
                    lowering_tier: low_tier,
                };
                let acc = residuals.entry(key).or_default();
                acc.count += 1;
                if acc.sample_sites.len() < MAX_SAMPLE_SITES_PER_GROUP {
                    let site = format!("{module}+0x{rva:x}");
                    if !acc.sample_sites.contains(&site) {
                        acc.sample_sites.push(site);
                    }
                }
            }
        }
    }

    let active_instructions = total_instructions.saturating_sub(trap_boundary_instructions);
    Ok(ModuleStaticCoverage {
        module: module.to_string(),
        path: path.to_string(),
        is_dll: pe.headers.is_dll(),
        functions_count: pdata.len(),
        total_instructions,
        trap_boundary_instructions,
        active_instructions,
        catalog_mapped_instructions,
        catalog_unmapped_instructions,
        arm64_lowered_instructions: has_lowering_check.then_some(arm64_lowered_instructions),
        non_arm64_instructions: has_lowering_check.then_some(non_arm64_instructions),
        unread_ranges,
        unread_range_samples,
    })
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
fn classify_lowering(ins: &iced_x86::Instruction) -> (&'static str, bool, bool) {
    use x86_runtime::emu::{instruction_lowering, InstructionLowering};
    match instruction_lowering(ins) {
        InstructionLowering::Arm64 => ("Arm64", false, true),
        InstructionLowering::FastInterpreter => ("FastInterpreter", false, false),
        InstructionLowering::MmxDispatch => ("MmxDispatch", false, false),
        InstructionLowering::GenericDispatch => {
            let is_trap = matches!(
                ins.mnemonic(),
                Mnemonic::Int3 | Mnemonic::Ud2 | Mnemonic::Int | Mnemonic::Syscall | Mnemonic::Sysenter
            );
            if is_trap {
                ("TrapOrBoundary", true, false)
            } else {
                ("GenericDispatch", false, false)
            }
        }
    }
}

#[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
fn classify_lowering(_ins: &iced_x86::Instruction) -> (&'static str, bool, bool) {
    ("unavailable", false, true)
}

fn split_location_module(location: &str) -> String {
    match location.split_once('+') {
        Some((m, _)) if !m.is_empty() => m.to_string(),
        _ => "<unknown>".to_string(),
    }
}

/// Parse a `port-runner --report-json` file into a [`RuntimeReportSummary`].
pub fn parse_runtime_report_file(path: &Path) -> Result<RuntimeReportSummary> {
    let raw = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    parse_runtime_report_str(&path.display().to_string(), &raw)
}

/// Parse a `port-runner --report-json` string into a [`RuntimeReportSummary`].
pub fn parse_runtime_report_str(path_label: &str, raw: &str) -> Result<RuntimeReportSummary> {
    let root = parse_json(raw).map_err(|e| anyhow::anyhow!("parse report JSON {path_label}: {e}"))?;
    let Some(fb) = root.get("aot_fallbacks") else {
        bail!("{path_label}: missing `aot_fallbacks` section (not a port-runner --report-json?)");
    };

    let target = root.get("target");
    let exit = root.get("exit");
    let tiers = root.get("tiers");

    let get_str = |obj: Option<&JsonValue>, k: &str| -> String {
        obj.and_then(|o| o.get(k))
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string()
    };
    let get_u64 = |obj: Option<&JsonValue>, k: &str| -> u64 {
        obj.and_then(|o| o.get(k))
            .and_then(JsonValue::as_u64)
            .unwrap_or(0)
    };

    let runtime_jit_reasons = fb
        .get("runtime_jit_reasons")
        .and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let reason = v.get("reason")?.as_str()?.to_string();
                    let count = v.get("count")?.as_u64()?;
                    Some((reason, count))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let top_mnemonics = fb
        .get("top_mnemonics")
        .and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let mn = v.get("mnemonic")?.as_str()?.to_string();
                    let count = v.get("count")?.as_u64()?;
                    Some((mn, count))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let mut by_mod_map: BTreeMap<String, RuntimeModuleResiduals> = BTreeMap::new();

    let top_sites = fb
        .get("top_sites")
        .and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let location = v.get("location")?.as_str()?.to_string();
                    let module = split_location_module(&location);
                    let ip = v.get("ip").and_then(JsonValue::as_u64).unwrap_or(0);
                    let kind = v
                        .get("kind")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("unknown")
                        .to_string();
                    let mnemonic = v
                        .get("mnemonic")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("?")
                        .to_string();
                    let count = v.get("count")?.as_u64()?;
                    let entry = by_mod_map
                        .entry(module.clone())
                        .or_insert_with(|| RuntimeModuleResiduals {
                            module: module.clone(),
                            ..Default::default()
                        });
                    entry.fallback_steps = entry.fallback_steps.saturating_add(count);
                    entry.fallback_sites += 1;
                    *entry.reasons.entry(kind.clone()).or_insert(0) += count;
                    Some(RuntimeFallbackSite {
                        location,
                        module,
                        ip,
                        kind,
                        mnemonic,
                        count,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let top_jit_compiles = fb
        .get("top_jit_compiles")
        .and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let location = v.get("location")?.as_str()?.to_string();
                    let module = split_location_module(&location);
                    let ip = v.get("ip").and_then(JsonValue::as_u64).unwrap_or(0);
                    let reason = v
                        .get("reason")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("unknown")
                        .to_string();
                    let count = v.get("count")?.as_u64()?;
                    let entry = by_mod_map
                        .entry(module.clone())
                        .or_insert_with(|| RuntimeModuleResiduals {
                            module: module.clone(),
                            ..Default::default()
                        });
                    entry.jit_compiles = entry.jit_compiles.saturating_add(count);
                    entry.jit_compile_sites += 1;
                    *entry.reasons.entry(reason.clone()).or_insert(0) += count;
                    Some(RuntimeJitSite {
                        location,
                        module,
                        ip,
                        reason,
                        count,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let mut by_module: Vec<RuntimeModuleResiduals> = by_mod_map.into_values().collect();
    by_module.sort_by(|a, b| {
        b.fallback_steps
            .saturating_add(b.jit_compiles)
            .cmp(&a.fallback_steps.saturating_add(a.jit_compiles))
            .then_with(|| a.module.cmp(&b.module))
    });

    let runtime_jit_compiles = get_u64(Some(fb), "runtime_jit_compiles");
    let interp_fast_steps = get_u64(Some(fb), "interp_fast_steps");
    let interp_generic_steps = get_u64(Some(fb), "interp_generic_steps");
    let interp_mmx_steps = get_u64(Some(fb), "interp_mmx_steps");
    let interp_trap_steps = get_u64(Some(fb), "interp_trap_steps");
    let soft_fp_steps = get_u64(Some(fb), "soft_fp_steps");
    let total_interp_steps = interp_fast_steps
        .saturating_add(interp_generic_steps)
        .saturating_add(interp_mmx_steps)
        .saturating_add(interp_trap_steps)
        .saturating_add(soft_fp_steps);
    let sampled_fallback_steps: u64 = top_sites
        .iter()
        .fold(0u64, |acc, s| acc.saturating_add(s.count));
    let sampled_jit_compiles: u64 = top_jit_compiles
        .iter()
        .fold(0u64, |acc, s| acc.saturating_add(s.count));
    let unattributed_fallback_steps = total_interp_steps.saturating_sub(sampled_fallback_steps);
    let unattributed_jit_compiles = runtime_jit_compiles.saturating_sub(sampled_jit_compiles);
    let by_module_is_sampled = unattributed_fallback_steps > 0 || unattributed_jit_compiles > 0;

    Ok(RuntimeReportSummary {
        path: path_label.to_string(),
        exe: get_str(target, "exe"),
        manifest: get_str(target, "manifest"),
        exit_kind: get_str(exit, "kind"),
        exit_code: exit
            .and_then(|e| e.get("code"))
            .and_then(JsonValue::as_i64)
            .unwrap_or(0),
        frames_presented: get_u64(exit, "frames_presented"),
        elapsed_ms: get_u64(exit, "elapsed_ms"),
        exec_mode: get_str(tiers, "exec_mode"),
        aot_active: tiers
            .and_then(|t| t.get("aot_active"))
            .and_then(JsonValue::as_bool)
            .unwrap_or(false),
        aot_kills: get_u64(tiers, "aot_kills"),
        aot_revived: get_u64(tiers, "aot_revived"),
        decoded_interp_blocks: get_u64(tiers, "decoded_interp_blocks"),
        jit_blocks_compiled: get_u64(tiers, "jit_blocks_compiled"),
        strict_mode: get_str(Some(fb), "strict_mode"),
        aot_insns: get_u64(Some(fb), "aot_insns"),
        runtime_jit_insns: get_u64(Some(fb), "runtime_jit_insns"),
        runtime_jit_compiles,
        interp_fast_steps,
        interp_generic_steps,
        interp_mmx_steps,
        interp_trap_steps,
        soft_fp_steps,
        total_fallbacks: get_u64(Some(fb), "total_fallbacks"),
        runtime_jit_reasons,
        top_mnemonics,
        top_sites,
        top_jit_compiles,
        by_module,
        by_module_is_sampled,
        sampled_fallback_steps,
        unattributed_fallback_steps,
        sampled_jit_compiles,
        unattributed_jit_compiles,
    })
}

/// Parse a `port-runner --frame-breakdown` JSON file into a [`FrameBreakdownAotSummary`].
pub fn parse_frame_breakdown_file(path: &Path) -> Result<FrameBreakdownAotSummary> {
    let raw = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    parse_frame_breakdown_str(&path.display().to_string(), &raw)
}

/// Parse a `port-runner --frame-breakdown` JSON string into a [`FrameBreakdownAotSummary`].
pub fn parse_frame_breakdown_str(path_label: &str, raw: &str) -> Result<FrameBreakdownAotSummary> {
    let root =
        parse_json(raw).map_err(|e| anyhow::anyhow!("parse frame-breakdown JSON {path_label}: {e}"))?;
    let Some(ja) = root.get("jit_aot") else {
        bail!("{path_label}: missing `jit_aot` section (not a port-runner --frame-breakdown JSON?)");
    };
    let win = root.get("window");
    let get_u64 = |obj: Option<&JsonValue>, k: &str| -> u64 {
        obj.and_then(|o| o.get(k))
            .and_then(JsonValue::as_u64)
            .unwrap_or(0)
    };
    let get_f64 = |obj: Option<&JsonValue>, k: &str| -> f64 {
        obj.and_then(|o| o.get(k))
            .and_then(JsonValue::as_f64)
            .unwrap_or(0.0)
    };
    let aot_insns = get_u64(Some(ja), "aot_insns");
    let runtime_jit_insns = get_u64(Some(ja), "runtime_jit_insns");
    let interp_fast_steps = get_u64(Some(ja), "interp_fast_steps");
    let interp_generic_steps = get_u64(Some(ja), "interp_generic_steps");
    let frame_count = get_u64(win, "frame_count");
    let total_insns = aot_insns
        .saturating_add(runtime_jit_insns)
        .saturating_add(interp_fast_steps)
        .saturating_add(interp_generic_steps);
    let aot_hit_pct = if frame_count == 0 || total_insns == 0 {
        0.0
    } else {
        ja.get("aot_hit_pct")
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| pct(aot_insns, total_insns))
    };

    Ok(FrameBreakdownAotSummary {
        path: path_label.to_string(),
        first_frame: get_u64(win, "first_frame"),
        last_frame: get_u64(win, "last_frame"),
        frame_count,
        fps: get_f64(win, "fps"),
        aot_insns,
        runtime_jit_insns,
        aot_hit_pct,
        aot_misses: get_u64(Some(ja), "aot_misses"),
        jit_compiles: get_u64(Some(ja), "jit_compiles"),
        jit_compile_ms_total: get_f64(Some(ja), "jit_compile_ms_total"),
        jit_compile_max_frame_ms: get_f64(Some(ja), "jit_compile_max_frame_ms"),
        aot_kills: get_u64(Some(ja), "aot_kills"),
        interp_fast_steps,
        interp_generic_steps,
    })
}

/// Inspect an on-disk `.aot` cache directory (`*.aot` + `callbacks/*.tsv`).
pub fn scan_aot_cache_dir(dir: &Path) -> Result<AotCacheSummary> {
    if !dir.is_dir() {
        bail!("AOT cache directory does not exist: {}", dir.display());
    }
    let mut modules_cached: Vec<(String, u64)> = Vec::new();
    let mut total_aot_bytes = 0u64;

    for entry in fs::read_dir(dir).with_context(|| format!("read_dir {}", dir.display()))? {
        let entry = entry?;
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(ext) = p.extension().and_then(|s| s.to_str()) else {
            continue;
        };
        if !ext.eq_ignore_ascii_case("aot") {
            continue;
        }
        let bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
        total_aot_bytes = total_aot_bytes.saturating_add(bytes);
        let stem = p
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mod_name = match stem.rsplit_once('-') {
            Some((prefix, hash))
                if hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                prefix.to_string()
            }
            _ => stem,
        };
        modules_cached.push((mod_name, bytes));
    }
    modules_cached.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut callback_profiles = Vec::new();
    let mut total_callback_entries = 0usize;
    let cb_dir = dir.join("callbacks");
    if cb_dir.is_dir() {
        for entry in fs::read_dir(&cb_dir).with_context(|| format!("read_dir {}", cb_dir.display()))? {
            let entry = entry?;
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            if !p
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("tsv"))
            {
                continue;
            }
            let raw = fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
            let prof = parse_callback_profile_tsv(&p, &raw);
            total_callback_entries += prof.total_entries;
            callback_profiles.push(prof);
        }
    }
    callback_profiles.sort_by(|a, b| {
        b.total_entries
            .cmp(&a.total_entries)
            .then_with(|| a.module.cmp(&b.module))
    });

    Ok(AotCacheSummary {
        dir: dir.display().to_string(),
        aot_files: modules_cached.len(),
        total_aot_bytes,
        modules_cached,
        callback_profiles,
        total_callback_entries,
    })
}

fn parse_callback_profile_tsv(path: &Path, raw: &str) -> CallbackProfileModule {
    let mut module = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut total_entries = 0usize;
    let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("# module=") {
            if !rest.trim().is_empty() {
                module = rest.trim().to_string();
            }
            continue;
        }
        if trimmed.starts_with('#') {
            continue;
        }
        let kind = trimmed
            .split('\t')
            .nth(1)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("callback");
        total_entries += 1;
        *by_kind.entry(kind.to_string()).or_insert(0) += 1;
    }

    CallbackProfileModule {
        module,
        total_entries,
        by_kind,
    }
}

/// Format a human-readable static + runtime AOT coverage report.
pub fn format_aot_coverage_report(rep: &AotCoverageReport) -> String {
    let mut out = String::new();

    if let Some(ref st) = rep.static_cov {
        let _ = writeln!(
            out,
            "=== Static AOT Coverage ({} PE modules, {} skipped) ===",
            st.modules.len(),
            st.skipped.len()
        );
        if st.has_lowering_check {
            let _ = writeln!(
                out,
                "  {:<36} {:>10} {:>10} {:>10} {:>10} {:>9} {:>9}",
                "Module", "Active", "CatMapped%", "Arm64%", "Unmapped", "NonArm64", "Traps"
            );
            for m in &st.modules {
                let _ = writeln!(
                    out,
                    "  {:<36} {:>10} {:>9.4}% {:>9.4}% {:>10} {:>9} {:>9}",
                    m.module,
                    m.active_instructions,
                    m.catalog_mapped_pct(),
                    m.arm64_lowered_pct().unwrap_or(100.0),
                    m.catalog_unmapped_instructions,
                    m.non_arm64_instructions.unwrap_or(0),
                    m.trap_boundary_instructions
                );
            }
            let _ = writeln!(
                out,
                "  {:-<36} {:-<10} {:-<10} {:-<10} {:-<10} {:-<9} {:-<9}",
                "", "", "", "", "", "", ""
            );
            let _ = writeln!(
                out,
                "  {:<36} {:>10} {:>9.4}% {:>9.4}% {:>10} {:>9} {:>9}",
                "TOTAL",
                st.active_instructions,
                st.catalog_mapped_pct(),
                st.arm64_lowered_pct().unwrap_or(100.0),
                st.catalog_unmapped_instructions,
                st.non_arm64_instructions.unwrap_or(0),
                st.trap_boundary_instructions
            );
        } else {
            let _ = writeln!(
                out,
                "  {:<36} {:>10} {:>10} {:>10} {:>9}",
                "Module", "Active", "CatMapped%", "Unmapped", "Traps"
            );
            for m in &st.modules {
                let _ = writeln!(
                    out,
                    "  {:<36} {:>10} {:>9.4}% {:>10} {:>9}",
                    m.module,
                    m.active_instructions,
                    m.catalog_mapped_pct(),
                    m.catalog_unmapped_instructions,
                    m.trap_boundary_instructions
                );
            }
            let _ = writeln!(
                out,
                "  {:<36} {:>10} {:>9.4}% {:>10} {:>9}",
                "TOTAL",
                st.active_instructions,
                st.catalog_mapped_pct(),
                st.catalog_unmapped_instructions,
                st.trap_boundary_instructions
            );
        }

        if st.has_incomplete_scan() {
            let _ = writeln!(
                out,
                "  Static Scan     : INCOMPLETE (unread_ranges={}, skipped_files={})",
                st.unread_ranges,
                st.skipped.len()
            );
            if !st.unread_range_samples.is_empty() {
                let _ = writeln!(
                    out,
                    "  Unread Samples  : {}",
                    st.unread_range_samples.join("; ")
                );
            }
            for (path, err) in st.skipped.iter().take(rep.max_residuals) {
                let _ = writeln!(out, "    skipped: {path} ({err})");
            }
        }

        if st.residuals.is_empty() {
            if !st.has_incomplete_scan() {
                let _ = writeln!(out, "  Static Residuals: 0 (100% static AOT mapped)");
            }
        } else {
            if st.catalog_unmapped_instructions == 0 && !st.has_incomplete_scan() {
                let _ = writeln!(
                    out,
                    "  Static Catalog  : 100.0000% mapped (0 unmapped); {} linear-.pdata non-Arm64 forms (may include inline jump-table/data bytes)",
                    st.non_arm64_instructions.unwrap_or(0)
                );
            }
            let shown = st.residuals.len().min(rep.max_residuals);
            let _ = writeln!(
                out,
                "  Static Residuals (showing {shown} of {} grouped forms):",
                st.residuals.len()
            );
            for r in st.residuals.iter().take(shown) {
                let _ = writeln!(
                    out,
                    "    {:>8}x  {:<18} {:<36} [cat={}, lower={}]  sites: {}",
                    r.count,
                    r.mnemonic,
                    r.code_form,
                    r.catalog_tier,
                    r.lowering_tier,
                    r.sample_sites.join(", ")
                );
            }
        }
        let _ = writeln!(out);
    }

    if let Some(ref rt) = rep.runtime_report {
        let _ = writeln!(out, "=== Runtime AOT Coverage ({}) ===", rt.path);
        let _ = writeln!(
            out,
            "  Exit         : {} (code={}, frames={}, elapsed_ms={}, mode={}, aot_active={})",
            rt.exit_kind, rt.exit_code, rt.frames_presented, rt.elapsed_ms, rt.exec_mode, rt.aot_active
        );
        if rt.has_executed_instructions() {
            let _ = writeln!(
                out,
                "  AOT Hit Rate : {:.4}% (aot_insns={}, non_aot_insns={}, total={})",
                rt.runtime_aot_hit_pct(),
                rt.aot_insns,
                rt.non_aot_insns(),
                rt.total_executed_insns()
            );
        } else {
            let _ = writeln!(
                out,
                "  AOT Hit Rate : N/A (0 guest instructions executed; no-run or early startup failure)"
            );
        }
        let _ = writeln!(
            out,
            "  Fallbacks    : total={}, runtime_jit_compiles={}, runtime_jit_insns={}, aot_kills={}, aot_revived={}",
            rt.total_fallbacks, rt.runtime_jit_compiles, rt.runtime_jit_insns, rt.aot_kills, rt.aot_revived
        );
        let _ = writeln!(
            out,
            "  Interp Steps : fast={}, generic={}, mmx={}, trap={}, soft_fp={}",
            rt.interp_fast_steps,
            rt.interp_generic_steps,
            rt.interp_mmx_steps,
            rt.interp_trap_steps,
            rt.soft_fp_steps
        );
        if !rt.runtime_jit_reasons.is_empty() {
            let parts: Vec<String> = rt
                .runtime_jit_reasons
                .iter()
                .map(|(r, c)| format!("{r}:{c}"))
                .collect();
            let _ = writeln!(out, "  JIT Reasons  : {}", parts.join(", "));
        }
        if !rt.by_module.is_empty() {
            if rt.by_module_is_sampled {
                let _ = writeln!(
                    out,
                    "  Residuals by Module (sampled lower bound from top {} fallback / {} JIT sites; unattributed: {} fallback steps, {} JIT compiles):",
                    rt.top_sites.len(),
                    rt.top_jit_compiles.len(),
                    rt.unattributed_fallback_steps,
                    rt.unattributed_jit_compiles
                );
            } else {
                let _ = writeln!(out, "  Residuals by Module (complete across all reported sites):");
            }
            let fb_label = if rt.by_module_is_sampled {
                "sampled_fallbacks"
            } else {
                "fallbacks"
            };
            let jit_label = if rt.by_module_is_sampled {
                "sampled_jit_compiles"
            } else {
                "jit_compiles"
            };
            for m in &rt.by_module {
                let reasons: Vec<String> = m.reasons.iter().map(|(k, v)| format!("{k}:{v}")).collect();
                let _ = writeln!(
                    out,
                    "    {:<36} {}={:<8} ({} sites)  {}={:<6} ({} sites)  [{}]",
                    m.module,
                    fb_label,
                    m.fallback_steps,
                    m.fallback_sites,
                    jit_label,
                    m.jit_compiles,
                    m.jit_compile_sites,
                    reasons.join(", ")
                );
            }
        } else if rt.by_module_is_sampled {
            let _ = writeln!(
                out,
                "  Residuals by Module: unavailable (unattributed: {} fallback steps, {} JIT compiles)",
                rt.unattributed_fallback_steps, rt.unattributed_jit_compiles
            );
        }
        if !rt.top_jit_compiles.is_empty() {
            let shown = rt.top_jit_compiles.len().min(rep.max_residuals);
            let _ = writeln!(
                out,
                "  Top Runtime JIT Compile Sites (showing {shown} of {}):",
                rt.top_jit_compiles.len()
            );
            for s in rt.top_jit_compiles.iter().take(shown) {
                let _ = writeln!(
                    out,
                    "    {:>8}x  {:<42} reason={}",
                    s.count, s.location, s.reason
                );
            }
        }
        if !rt.top_sites.is_empty() {
            let shown = rt.top_sites.len().min(rep.max_residuals);
            let _ = writeln!(
                out,
                "  Top Interpreter Fallback Sites (showing {shown} of {}):",
                rt.top_sites.len()
            );
            for s in rt.top_sites.iter().take(shown) {
                let _ = writeln!(
                    out,
                    "    {:>8}x  {:<42} kind={:<14} mnemonic={}",
                    s.count, s.location, s.kind, s.mnemonic
                );
            }
        }
        if !rt.has_executed_instructions() {
            let _ = writeln!(
                out,
                "  Runtime Status: INCOMPLETE (no guest instructions executed)"
            );
        } else if !rt.has_gaps() {
            let _ = writeln!(out, "  Runtime Residuals: 0 (100% runtime AOT hit)");
        }
        let _ = writeln!(out);
    }

    if let Some(ref fb) = rep.frame_breakdown {
        let _ = writeln!(
            out,
            "=== Frame-Window AOT Coverage (frames {}..={}, {} frames, {:.2} FPS) ===",
            fb.first_frame, fb.last_frame, fb.frame_count, fb.fps
        );
        if fb.has_executed_instructions() {
            let _ = writeln!(
                out,
                "  Window AOT Hit : {:.4}% (aot_insns={}, runtime_jit_insns={}, interp_fast={}, interp_generic={})",
                fb.aot_hit_pct, fb.aot_insns, fb.runtime_jit_insns, fb.interp_fast_steps, fb.interp_generic_steps
            );
        } else {
            let _ = writeln!(
                out,
                "  Window AOT Hit : N/A (0 frames or 0 guest instructions executed)"
            );
        }
        let _ = writeln!(
            out,
            "  Window Stalls  : aot_misses={}, jit_compiles={}, jit_compile_ms={:.3} (max_frame={:.3} ms), aot_kills={}",
            fb.aot_misses, fb.jit_compiles, fb.jit_compile_ms_total, fb.jit_compile_max_frame_ms, fb.aot_kills
        );
        let _ = writeln!(out);
    }

    if let Some(ref cache) = rep.aot_cache {
        let _ = writeln!(
            out,
            "=== AOT Cache & Callback Profile ({}) ===",
            cache.dir
        );
        let _ = writeln!(
            out,
            "  Cached .aot Files : {} files ({:.2} MiB total)",
            cache.aot_files,
            cache.total_aot_bytes as f64 / (1024.0 * 1024.0)
        );
        let _ = writeln!(
            out,
            "  Callback Profiles : {} modules ({} discovered entries)",
            cache.callback_profiles.len(),
            cache.total_callback_entries
        );
        for cb in cache.callback_profiles.iter().take(rep.max_residuals) {
            let kinds: Vec<String> = cb.by_kind.iter().map(|(k, v)| format!("{k}:{v}")).collect();
            let _ = writeln!(
                out,
                "    {:<36} {:>8} entries [{}]",
                cb.module,
                cb.total_entries,
                kinds.join(", ")
            );
        }
    }

    out
}

/// Convert an [`AotCoverageReport`] into a schema-v1 [`JsonValue`] data payload.
pub fn aot_coverage_data_json(rep: &AotCoverageReport) -> JsonValue {
    let static_val = match rep.static_cov {
        Some(ref st) => {
            let modules: Vec<JsonValue> = st
                .modules
                .iter()
                .map(|m| {
                    let mut o = JsonObj::new()
                        .str("module", m.module.clone())
                        .str("path", m.path.clone())
                        .bool("is_dll", m.is_dll)
                        .usize("functions_count", m.functions_count)
                        .u64("total_instructions", m.total_instructions)
                        .u64("trap_boundary_instructions", m.trap_boundary_instructions)
                        .u64("active_instructions", m.active_instructions)
                        .u64("catalog_mapped_instructions", m.catalog_mapped_instructions)
                        .u64("catalog_unmapped_instructions", m.catalog_unmapped_instructions)
                        .f64("catalog_mapped_pct", m.catalog_mapped_pct())
                        .u64("unread_ranges", m.unread_ranges)
                        .val(
                            "unread_range_samples",
                            JsonValue::Array(
                                m.unread_range_samples
                                    .iter()
                                    .map(|s| JsonValue::Str(s.clone()))
                                    .collect(),
                            ),
                        );
                    if let Some(n) = m.arm64_lowered_instructions {
                        o = o.u64("arm64_lowered_instructions", n);
                    }
                    if let Some(n) = m.non_arm64_instructions {
                        o = o.u64("non_arm64_instructions", n);
                    }
                    if let Some(p) = m.arm64_lowered_pct() {
                        o = o.f64("arm64_lowered_pct", p);
                    }
                    o.build()
                })
                .collect();
            let residuals: Vec<JsonValue> = st
                .residuals
                .iter()
                .take(rep.max_residuals)
                .map(|r| {
                    JsonObj::new()
                        .str("mnemonic", r.mnemonic.clone())
                        .str("code_form", r.code_form.clone())
                        .str("catalog_tier", r.catalog_tier)
                        .str("lowering_tier", r.lowering_tier)
                        .u64("count", r.count)
                        .val(
                            "sample_sites",
                            JsonValue::Array(
                                r.sample_sites
                                    .iter()
                                    .map(|s| JsonValue::Str(s.clone()))
                                    .collect(),
                            ),
                        )
                        .build()
                })
                .collect();
            let skipped: Vec<JsonValue> = st
                .skipped
                .iter()
                .map(|(p, e)| JsonObj::new().str("path", p.clone()).str("error", e.clone()).build())
                .collect();
            let mut o = JsonObj::new()
                .bool("has_lowering_check", st.has_lowering_check)
                .usize("modules_scanned", st.modules.len())
                .u64("total_instructions", st.total_instructions)
                .u64("trap_boundary_instructions", st.trap_boundary_instructions)
                .u64("active_instructions", st.active_instructions)
                .u64("catalog_mapped_instructions", st.catalog_mapped_instructions)
                .u64("catalog_unmapped_instructions", st.catalog_unmapped_instructions)
                .f64("catalog_mapped_pct", st.catalog_mapped_pct())
                .u64("unread_ranges", st.unread_ranges)
                .bool("has_incomplete_scan", st.has_incomplete_scan())
                .val(
                    "unread_range_samples",
                    JsonValue::Array(
                        st.unread_range_samples
                            .iter()
                            .map(|s| JsonValue::Str(s.clone()))
                            .collect(),
                    ),
                )
                .usize("residual_groups_total", st.residuals.len())
                .val("modules", JsonValue::Array(modules))
                .val("residuals", JsonValue::Array(residuals))
                .val("skipped", JsonValue::Array(skipped));
            if let Some(n) = st.arm64_lowered_instructions {
                o = o.u64("arm64_lowered_instructions", n);
            }
            if let Some(n) = st.non_arm64_instructions {
                o = o.u64("non_arm64_instructions", n);
            }
            if let Some(p) = st.arm64_lowered_pct() {
                o = o.f64("arm64_lowered_pct", p);
            }
            o.build()
        }
        None => JsonValue::Null,
    };

    let runtime_val = match rep.runtime_report {
        Some(ref rt) => {
            let by_mod: Vec<JsonValue> = rt
                .by_module
                .iter()
                .map(|m| {
                    let reasons = m
                        .reasons
                        .iter()
                        .map(|(k, &v)| {
                            JsonObj::new().str("reason", k.clone()).u64("count", v).build()
                        })
                        .collect();
                    JsonObj::new()
                        .str("module", m.module.clone())
                        .bool("is_sampled_lower_bound", rt.by_module_is_sampled)
                        .u64("sampled_fallback_steps", m.fallback_steps)
                        .usize("sampled_fallback_sites", m.fallback_sites)
                        .u64("sampled_jit_compiles", m.jit_compiles)
                        .usize("sampled_jit_compile_sites", m.jit_compile_sites)
                        .val("reasons", JsonValue::Array(reasons))
                        .build()
                })
                .collect();
            let sites: Vec<JsonValue> = rt
                .top_sites
                .iter()
                .take(rep.max_residuals)
                .map(|s| {
                    JsonObj::new()
                        .str("location", s.location.clone())
                        .str("module", s.module.clone())
                        .u64("ip", s.ip)
                        .str("kind", s.kind.clone())
                        .str("mnemonic", s.mnemonic.clone())
                        .u64("count", s.count)
                        .build()
                })
                .collect();
            let jit_sites: Vec<JsonValue> = rt
                .top_jit_compiles
                .iter()
                .take(rep.max_residuals)
                .map(|s| {
                    JsonObj::new()
                        .str("location", s.location.clone())
                        .str("module", s.module.clone())
                        .u64("ip", s.ip)
                        .str("reason", s.reason.clone())
                        .u64("count", s.count)
                        .build()
                })
                .collect();
            JsonObj::new()
                .str("path", rt.path.clone())
                .str("exe", rt.exe.clone())
                .str("manifest", rt.manifest.clone())
                .str("exit_kind", rt.exit_kind.clone())
                .i64("exit_code", rt.exit_code)
                .u64("frames_presented", rt.frames_presented)
                .u64("elapsed_ms", rt.elapsed_ms)
                .str("exec_mode", rt.exec_mode.clone())
                .bool("aot_active", rt.aot_active)
                .u64("aot_kills", rt.aot_kills)
                .u64("aot_revived", rt.aot_revived)
                .u64("decoded_interp_blocks", rt.decoded_interp_blocks)
                .u64("jit_blocks_compiled", rt.jit_blocks_compiled)
                .str("strict_mode", rt.strict_mode.clone())
                .u64("aot_insns", rt.aot_insns)
                .u64("runtime_jit_insns", rt.runtime_jit_insns)
                .u64("non_aot_insns", rt.non_aot_insns())
                .u64("total_executed_insns", rt.total_executed_insns())
                .bool("has_executed_instructions", rt.has_executed_instructions())
                .f64("runtime_aot_hit_pct", rt.runtime_aot_hit_pct())
                .u64("runtime_jit_compiles", rt.runtime_jit_compiles)
                .u64("interp_fast_steps", rt.interp_fast_steps)
                .u64("interp_generic_steps", rt.interp_generic_steps)
                .u64("interp_mmx_steps", rt.interp_mmx_steps)
                .u64("interp_trap_steps", rt.interp_trap_steps)
                .u64("soft_fp_steps", rt.soft_fp_steps)
                .u64("total_fallbacks", rt.total_fallbacks)
                .bool("by_module_is_sampled", rt.by_module_is_sampled)
                .u64("sampled_fallback_steps", rt.sampled_fallback_steps)
                .u64("unattributed_fallback_steps", rt.unattributed_fallback_steps)
                .u64("sampled_jit_compiles", rt.sampled_jit_compiles)
                .u64("unattributed_jit_compiles", rt.unattributed_jit_compiles)
                .val("by_module", JsonValue::Array(by_mod))
                .val("top_jit_compiles", JsonValue::Array(jit_sites))
                .val("top_sites", JsonValue::Array(sites))
                .build()
        }
        None => JsonValue::Null,
    };

    let fb_val = match rep.frame_breakdown {
        Some(ref fb) => JsonObj::new()
            .str("path", fb.path.clone())
            .u64("first_frame", fb.first_frame)
            .u64("last_frame", fb.last_frame)
            .u64("frame_count", fb.frame_count)
            .f64("fps", fb.fps)
            .u64("aot_insns", fb.aot_insns)
            .u64("runtime_jit_insns", fb.runtime_jit_insns)
            .bool("has_executed_instructions", fb.has_executed_instructions())
            .f64("aot_hit_pct", fb.aot_hit_pct)
            .u64("aot_misses", fb.aot_misses)
            .u64("jit_compiles", fb.jit_compiles)
            .f64("jit_compile_ms_total", fb.jit_compile_ms_total)
            .f64("jit_compile_max_frame_ms", fb.jit_compile_max_frame_ms)
            .u64("aot_kills", fb.aot_kills)
            .u64("interp_fast_steps", fb.interp_fast_steps)
            .u64("interp_generic_steps", fb.interp_generic_steps)
            .build(),
        None => JsonValue::Null,
    };

    let cache_val = match rep.aot_cache {
        Some(ref c) => {
            let cached = c
                .modules_cached
                .iter()
                .map(|(m, b)| JsonObj::new().str("module", m.clone()).u64("bytes", *b).build())
                .collect();
            let profiles = c
                .callback_profiles
                .iter()
                .map(|p| {
                    let kinds = p
                        .by_kind
                        .iter()
                        .map(|(k, &v)| JsonObj::new().str("kind", k.clone()).usize("count", v).build())
                        .collect();
                    JsonObj::new()
                        .str("module", p.module.clone())
                        .usize("total_entries", p.total_entries)
                        .val("by_kind", JsonValue::Array(kinds))
                        .build()
                })
                .collect();
            JsonObj::new()
                .str("dir", c.dir.clone())
                .usize("aot_files", c.aot_files)
                .u64("total_aot_bytes", c.total_aot_bytes)
                .usize("total_callback_entries", c.total_callback_entries)
                .val("modules_cached", JsonValue::Array(cached))
                .val("callback_profiles", JsonValue::Array(profiles))
                .build()
        }
        None => JsonValue::Null,
    };

    JsonObj::new()
        .bool("has_gaps", rep.has_gaps())
        .bool("has_incomplete_scan", rep.has_incomplete_scan())
        .bool("has_catalog_gaps", rep.has_catalog_gaps())
        .bool("has_lowering_gaps", rep.has_lowering_gaps())
        .bool("has_runtime_gaps", rep.has_runtime_gaps())
        .val("static", static_val)
        .val("runtime_report", runtime_val)
        .val("frame_breakdown", fb_val)
        .val("aot_cache", cache_val)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal valid PE32+ image with `.text` containing `code` at RVA `0x1000`.
    fn build_synthetic_pe(code: &[u8]) -> Vec<u8> {
        let sec_raw_size = ((code.len().max(1) + 0x1FF) / 0x200) * 0x200;
        let sec_virt_size = ((code.len().max(1) + 0xFFF) / 0x1000) * 0x1000;
        let mut buf = vec![0u8; 0x200 + sec_raw_size];

        // DOS header
        buf[0..2].copy_from_slice(b"MZ");
        let pe_off = 0x80usize;
        buf[0x3C..0x40].copy_from_slice(&(pe_off as u32).to_le_bytes());

        // PE signature + COFF header (AMD64, 1 section)
        buf[pe_off..pe_off + 4].copy_from_slice(b"PE\0\0");
        let coff = pe_off + 4;
        buf[coff..coff + 2].copy_from_slice(&0x8664u16.to_le_bytes()); // Machine = AMD64
        buf[coff + 2..coff + 4].copy_from_slice(&1u16.to_le_bytes()); // NumberOfSections = 1
        let opt_size = 0xF0u16;
        buf[coff + 16..coff + 18].copy_from_slice(&opt_size.to_le_bytes());
        buf[coff + 18..coff + 20].copy_from_slice(&0x2022u16.to_le_bytes()); // DLL + EXEC

        // Optional header PE32+ (magic 0x20B)
        let opt = coff + 20;
        buf[opt..opt + 2].copy_from_slice(&0x020Bu16.to_le_bytes());
        buf[opt + 16..opt + 20].copy_from_slice(&0x1000u32.to_le_bytes()); // AddressOfEntryPoint
        buf[opt + 24..opt + 32].copy_from_slice(&0x1_8000_0000u64.to_le_bytes()); // ImageBase
        buf[opt + 32..opt + 36].copy_from_slice(&0x1000u32.to_le_bytes()); // SectionAlignment
        buf[opt + 36..opt + 40].copy_from_slice(&0x200u32.to_le_bytes()); // FileAlignment
        let size_of_image = (0x1000 + sec_virt_size) as u32;
        buf[opt + 56..opt + 60].copy_from_slice(&size_of_image.to_le_bytes());
        buf[opt + 60..opt + 64].copy_from_slice(&0x200u32.to_le_bytes()); // SizeOfHeaders
        buf[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes()); // NumberOfRvaAndSizes

        // Section header `.text`
        let sec = opt + opt_size as usize;
        buf[sec..sec + 8].copy_from_slice(b".text\0\0\0");
        buf[sec + 8..sec + 12].copy_from_slice(&(code.len() as u32).to_le_bytes()); // VirtualSize
        buf[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes()); // VirtualAddress
        buf[sec + 16..sec + 20].copy_from_slice(&(sec_raw_size as u32).to_le_bytes());
        buf[sec + 20..sec + 24].copy_from_slice(&0x200u32.to_le_bytes()); // PointerToRawData
        buf[sec + 36..sec + 40].copy_from_slice(&0x6000_0020u32.to_le_bytes()); // CODE|EXEC|READ

        buf[0x200..0x200 + code.len()].copy_from_slice(code);
        buf
    }

    #[test]
    fn static_pe_scan_reports_100_pct_and_groups_residuals() {
        // 1. Clean PE: mov eax, ecx; add eax, 1; ret; int3 (trap excluded from active)
        let clean_code = [0x89, 0xC8, 0x83, 0xC0, 0x01, 0xC3, 0xCC];
        let clean_pe = build_synthetic_pe(&clean_code);
        let (cov, res) = scan_pe_static_coverage_bytes("clean.dll", &clean_pe).unwrap();
        assert_eq!(cov.total_instructions, 4);
        assert_eq!(cov.trap_boundary_instructions, 1);
        assert_eq!(cov.active_instructions, 3);
        assert_eq!(cov.catalog_mapped_instructions, 3);
        assert_eq!(cov.catalog_unmapped_instructions, 0);
        assert!((cov.catalog_mapped_pct() - 100.0).abs() < 1e-6);
        assert!(res.is_empty(), "clean PE must have 0 residuals, got {res:?}");

        // 2. PE with an unmapped AVX-512 VPOPCNTDQ instruction (`vpopcntd xmm0, xmm1` =
        //    62 F2 7D 08 55 C1) alongside valid ops:
        //    add eax, 1; vpopcntd xmm0, xmm1; vpopcntd xmm0, xmm1; ret
        let gap_code = [
            0x83, 0xC0, 0x01, // add eax, 1 (@ 0x1000)
            0x62, 0xF2, 0x7D, 0x08, 0x55, 0xC1, // vpopcntd xmm0, xmm1 (@ 0x1003)
            0x62, 0xF2, 0x7D, 0x08, 0x55, 0xC1, // vpopcntd xmm0, xmm1 (@ 0x1009)
            0xC3, // ret (@ 0x100f)
        ];
        let gap_pe = build_synthetic_pe(&gap_code);
        let (cov2, res2) = scan_pe_static_coverage_bytes("gap.dll", &gap_pe).unwrap();
        assert_eq!(cov2.active_instructions, 4);
        assert_eq!(cov2.catalog_mapped_instructions, 2);
        assert_eq!(cov2.catalog_unmapped_instructions, 2);
        assert!((cov2.catalog_mapped_pct() - 50.0).abs() < 1e-6);
        assert_eq!(res2.len(), 1);
        assert_eq!(res2[0].mnemonic, "vpopcntd");
        assert_eq!(res2[0].catalog_tier, "UNMAPPED");
        assert_eq!(res2[0].count, 2);
        assert_eq!(res2[0].sample_sites, vec!["gap.dll+0x1003", "gap.dll+0x1009"]);

        // 3. Truncated PE whose `.text` raw section extends past EOF must mark the scan
        //    incomplete, report 0% (never 100%), and fail strict verification.
        let mut trunc_pe = build_synthetic_pe(&clean_code);
        trunc_pe.truncate(0x200);
        let (cov3, _res3) = scan_pe_static_coverage_bytes("trunc.dll", &trunc_pe).unwrap();
        assert_eq!(cov3.active_instructions, 0);
        assert_eq!(cov3.unread_ranges, 1);
        assert_eq!(cov3.unread_range_samples.len(), 1);
        assert!((cov3.catalog_mapped_pct() - 0.0).abs() < 1e-6);
        let static_rep = StaticCoverageReport {
            has_lowering_check: false,
            modules: vec![cov3],
            skipped: Vec::new(),
            total_instructions: 0,
            trap_boundary_instructions: 0,
            active_instructions: 0,
            catalog_mapped_instructions: 0,
            catalog_unmapped_instructions: 0,
            arm64_lowered_instructions: None,
            non_arm64_instructions: None,
            unread_ranges: 1,
            unread_range_samples: vec!["trunc.dll+0x1000..0x1007 (out of bounds)".to_string()],
            residuals: Vec::new(),
        };
        assert!(static_rep.has_incomplete_scan());
        assert!(static_rep.has_gaps());
        assert!((static_rep.catalog_mapped_pct() - 0.0).abs() < 1e-6);
        let rep = AotCoverageReport {
            static_cov: Some(static_rep),
            runtime_report: None,
            frame_breakdown: None,
            aot_cache: None,
            max_residuals: 16,
        };
        assert!(rep.has_gaps());
        let txt = format_aot_coverage_report(&rep);
        assert!(txt.contains("INCOMPLETE"), "expected INCOMPLETE marker in:\n{txt}");
        assert!(!txt.contains("100% static AOT mapped"));

        // 4. Static report without ARM64 lowering check (non-aarch64-macos host) must NOT
        //    pass --strict-arm64 silently even when catalog coverage is 100%.
        let mut clean_no_lowering = cov;
        clean_no_lowering.arm64_lowered_instructions = None;
        clean_no_lowering.non_arm64_instructions = None;
        let no_low_rep = AotCoverageReport {
            static_cov: Some(StaticCoverageReport {
                has_lowering_check: false,
                modules: vec![clean_no_lowering],
                skipped: Vec::new(),
                total_instructions: 4,
                trap_boundary_instructions: 1,
                active_instructions: 3,
                catalog_mapped_instructions: 3,
                catalog_unmapped_instructions: 0,
                arm64_lowered_instructions: None,
                non_arm64_instructions: None,
                unread_ranges: 0,
                unread_range_samples: Vec::new(),
                residuals: Vec::new(),
            }),
            runtime_report: None,
            frame_breakdown: None,
            aot_cache: None,
            max_residuals: 16,
        };
        assert!(!no_low_rep.has_gaps());
        assert!(no_low_rep.has_lowering_check_unavailable());
        assert!(no_low_rep.has_strict_arm64_gaps());
    }

    #[test]
    fn runtime_report_parses_100_pct_and_residual_grouping() {
        let clean_json = r#"{
          "schema_version": 1,
          "target": {"exe": "game.exe", "manifest": "games/demo/game.toml"},
          "exit": {"kind": "clean_exit", "code": 0, "frames_presented": 600, "elapsed_ms": 10000},
          "tiers": {"exec_mode": "auto", "aot_active": true, "aot_kills": 0, "aot_revived": 0, "decoded_interp_blocks": 0, "jit_blocks_compiled": 0},
          "aot_fallbacks": {
            "strict_mode": "report",
            "aot_insns": 500000000,
            "runtime_jit_insns": 0,
            "runtime_jit_compiles": 0,
            "interp_fast_steps": 0,
            "interp_generic_steps": 0,
            "interp_mmx_steps": 0,
            "interp_trap_steps": 0,
            "soft_fp_steps": 0,
            "total_fallbacks": 0,
            "runtime_jit_reasons": [],
            "top_mnemonics": [],
            "top_sites": [],
            "top_jit_compiles": []
          }
        }"#;
        let clean = parse_runtime_report_str("clean.json", clean_json).unwrap();
        assert!(!clean.has_gaps());
        assert!((clean.runtime_aot_hit_pct() - 100.0).abs() < 1e-9);
        assert!(clean.by_module.is_empty());

        let residual_json = r#"{
          "schema_version": 1,
          "target": {"exe": "game.exe", "manifest": ""},
          "exit": {"kind": "clean_exit", "code": 0, "frames_presented": 120, "elapsed_ms": 2000},
          "tiers": {"exec_mode": "auto", "aot_active": true, "aot_kills": 2, "aot_revived": 0, "decoded_interp_blocks": 5, "jit_blocks_compiled": 3},
          "aot_fallbacks": {
            "strict_mode": "report",
            "aot_insns": 9000,
            "runtime_jit_insns": 750,
            "runtime_jit_compiles": 3,
            "interp_fast_steps": 250,
            "interp_generic_steps": 0,
            "interp_mmx_steps": 0,
            "interp_trap_steps": 0,
            "soft_fp_steps": 0,
            "total_fallbacks": 253,
            "runtime_jit_reasons": [{"reason": "aot_miss", "count": 2}, {"reason": "revalidation_dead", "count": 1}],
            "top_mnemonics": [{"mnemonic": "mov", "count": 200}],
            "top_sites": [
              {"location": "foo.dll+0x1234", "ip": 4096, "kind": "interp_fast", "mnemonic": "mov", "count": 200},
              {"location": "bar.dll+0x5678", "ip": 8192, "kind": "interp_fast", "mnemonic": "jmp", "count": 50}
            ],
            "top_jit_compiles": [
              {"location": "foo.dll+0x2000", "ip": 12288, "reason": "aot_miss", "count": 2},
              {"location": "game.exe+0x3000", "ip": 16384, "reason": "revalidation_dead", "count": 1}
            ]
          }
        }"#;
        let res = parse_runtime_report_str("res.json", residual_json).unwrap();
        assert!(res.has_gaps());
        assert_eq!(res.non_aot_insns(), 1000);
        assert_eq!(res.total_executed_insns(), 10000);
        assert!((res.runtime_aot_hit_pct() - 90.0).abs() < 1e-6);
        assert!(!res.by_module_is_sampled);
        assert_eq!(res.sampled_fallback_steps, 250);
        assert_eq!(res.unattributed_fallback_steps, 0);
        assert_eq!(res.sampled_jit_compiles, 3);
        assert_eq!(res.unattributed_jit_compiles, 0);
        assert_eq!(res.by_module.len(), 3);
        assert_eq!(res.by_module[0].module, "foo.dll");
        assert_eq!(res.by_module[0].fallback_steps, 200);
        assert_eq!(res.by_module[0].jit_compiles, 2);
        assert_eq!(res.by_module[1].module, "bar.dll");
        assert_eq!(res.by_module[2].module, "game.exe");

        // Top-site truncation: producer capped top_sites / top_jit_compiles below totals.
        let sampled_json = r#"{
          "schema_version": 1,
          "target": {"exe": "game.exe", "manifest": ""},
          "exit": {"kind": "clean_exit", "code": 0, "frames_presented": 120, "elapsed_ms": 2000},
          "tiers": {"exec_mode": "auto", "aot_active": true, "aot_kills": 0, "aot_revived": 0, "decoded_interp_blocks": 50, "jit_blocks_compiled": 9},
          "aot_fallbacks": {
            "strict_mode": "report",
            "aot_insns": 10000,
            "runtime_jit_insns": 500,
            "runtime_jit_compiles": 9,
            "interp_fast_steps": 423,
            "interp_generic_steps": 0,
            "interp_mmx_steps": 0,
            "interp_trap_steps": 0,
            "soft_fp_steps": 0,
            "total_fallbacks": 432,
            "runtime_jit_reasons": [{"reason": "aot_miss", "count": 9}],
            "top_mnemonics": [{"mnemonic": "mov", "count": 88}],
            "top_sites": [
              {"location": "foo.dll+0x1234", "ip": 4096, "kind": "interp_fast", "mnemonic": "mov", "count": 88}
            ],
            "top_jit_compiles": [
              {"location": "foo.dll+0x2000", "ip": 12288, "reason": "aot_miss", "count": 3}
            ]
          }
        }"#;
        let sampled = parse_runtime_report_str("sampled.json", sampled_json).unwrap();
        assert!(sampled.by_module_is_sampled);
        assert_eq!(sampled.sampled_fallback_steps, 88);
        assert_eq!(sampled.unattributed_fallback_steps, 335);
        assert_eq!(sampled.sampled_jit_compiles, 3);
        assert_eq!(sampled.unattributed_jit_compiles, 6);
        let rep = AotCoverageReport {
            static_cov: None,
            runtime_report: Some(sampled),
            frame_breakdown: None,
            aot_cache: None,
            max_residuals: 16,
        };
        let txt = format_aot_coverage_report(&rep);
        assert!(txt.contains("sampled lower bound"), "expected sampled label in:\n{txt}");
        let jv = aot_coverage_data_json(&rep);
        assert_eq!(
            jv.get("runtime_report")
                .and_then(|r| r.get("by_module_is_sampled"))
                .and_then(JsonValue::as_bool),
            Some(true)
        );

        // Zero executed guest instructions (--no-run or early startup failure) must NOT
        // claim 100% runtime AOT hit or pass strict verification.
        let norun_json = r#"{
          "schema_version": 1,
          "target": {"exe": "game.exe", "manifest": ""},
          "exit": {"kind": "no_run", "code": 0, "frames_presented": 0, "elapsed_ms": 12},
          "tiers": {"exec_mode": "auto", "aot_active": false, "aot_kills": 0, "aot_revived": 0, "decoded_interp_blocks": 0, "jit_blocks_compiled": 0},
          "aot_fallbacks": {
            "strict_mode": "report",
            "aot_insns": 0,
            "runtime_jit_insns": 0,
            "runtime_jit_compiles": 0,
            "interp_fast_steps": 0,
            "interp_generic_steps": 0,
            "interp_mmx_steps": 0,
            "interp_trap_steps": 0,
            "soft_fp_steps": 0,
            "total_fallbacks": 0,
            "runtime_jit_reasons": [],
            "top_mnemonics": [],
            "top_sites": [],
            "top_jit_compiles": []
          }
        }"#;
        let norun = parse_runtime_report_str("norun.json", norun_json).unwrap();
        assert!(!norun.has_executed_instructions());
        assert!(norun.has_gaps());
        assert!((norun.runtime_aot_hit_pct() - 0.0).abs() < 1e-9);
        let norun_rep = AotCoverageReport {
            static_cov: None,
            runtime_report: Some(norun),
            frame_breakdown: None,
            aot_cache: None,
            max_residuals: 16,
        };
        assert!(norun_rep.has_unexecuted_runtime());
        assert!(norun_rep.has_gaps());
        let norun_txt = format_aot_coverage_report(&norun_rep);
        assert!(norun_txt.contains("INCOMPLETE"), "expected INCOMPLETE in:\n{norun_txt}");
        assert!(!norun_txt.contains("100% runtime AOT hit"));
    }

    #[test]
    fn frame_breakdown_and_cache_profile_and_json_roundtrip() {
        let fb_json = r#"{
          "schema_version": 1,
          "window": {"first_frame": 2, "last_frame": 100, "frame_count": 99, "fps": 60.25},
          "jit_aot": {
            "aot_insns": 1000000,
            "runtime_jit_insns": 0,
            "aot_hit_pct": 100.0,
            "aot_misses": 0,
            "jit_compiles": 0,
            "jit_compile_ms_total": 0.0,
            "jit_compile_max_frame_ms": 0.0,
            "aot_kills": 0,
            "interp_fast_steps": 0,
            "interp_generic_steps": 0
          }
        }"#;
        let fb = parse_frame_breakdown_str("fb.json", fb_json).unwrap();
        assert!(!fb.has_gaps());
        assert_eq!(fb.frame_count, 99);
        assert!((fb.aot_hit_pct - 100.0).abs() < 1e-6);

        let cb_tsv = "# port-factory-callbacks v1\n# module=demo.dll\n0x00001000\tcallback\n0x00002000\taot_miss\n0x00003000\tcallback\n";
        let prof = parse_callback_profile_tsv(Path::new("demo.dll-deadbeef.tsv"), cb_tsv);
        assert_eq!(prof.module, "demo.dll");
        assert_eq!(prof.total_entries, 3);
        assert_eq!(prof.by_kind.get("callback"), Some(&2));
        assert_eq!(prof.by_kind.get("aot_miss"), Some(&1));

        let rep = AotCoverageReport {
            static_cov: None,
            runtime_report: None,
            frame_breakdown: Some(fb),
            aot_cache: None,
            max_residuals: 16,
        };
        let text = format_aot_coverage_report(&rep);
        assert!(text.contains("100.0000%"));
        let jv = aot_coverage_data_json(&rep);
        assert_eq!(jv.get("has_gaps").and_then(JsonValue::as_bool), Some(false));

        // Zero-frame / zero-instruction frame breakdown must fail strict verification.
        let empty_fb_json = r#"{
          "schema_version": 1,
          "window": {"first_frame": 0, "last_frame": 0, "frame_count": 0, "fps": 0.0},
          "jit_aot": {
            "aot_insns": 0,
            "runtime_jit_insns": 0,
            "aot_hit_pct": 100.0,
            "aot_misses": 0,
            "jit_compiles": 0,
            "jit_compile_ms_total": 0.0,
            "jit_compile_max_frame_ms": 0.0,
            "aot_kills": 0,
            "interp_fast_steps": 0,
            "interp_generic_steps": 0
          }
        }"#;
        let empty_fb = parse_frame_breakdown_str("empty_fb.json", empty_fb_json).unwrap();
        assert!(!empty_fb.has_executed_instructions());
        assert!(empty_fb.has_gaps());
        assert!((empty_fb.aot_hit_pct - 0.0).abs() < 1e-9);
    }
}
