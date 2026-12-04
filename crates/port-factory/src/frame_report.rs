//! Actionable CPU/GPU frame-correlated profiler CLI helpers (`pc-map` and `frame-report`).
//!
//! - `pc-map`: resolves native AOT PC offsets (`block_rva:hot+0x..` / `cold+0x..`, or
//!   `block_detail` rows parsed from an existing `pc-sample-*.txt` log) against an `.aot` file
//!   (using an opt-in `.pcmap` sidecar if present, or backward-compatible word-for-word verified
//!   re-translation against the PE binary, including legacy `codegen_hash` `.aot` images).
//! - `frame-report`: parses any `port-runner --frame-breakdown` JSON report and renders a unified
//!   correlated report across CPU mapped guest sites, alignment traps, honest multi-shader GPU
//!   encoders (`encoder_boundary` vs `per_operation_split`), pipeline variants & critical-vs-worker
//!   lifecycle events, and per-frame timeline joins. An optional verified portable PSO manifest
//!   adds original shader identities and replay priorities. See `docs/FRAME_RECIPE_REPORT.md`.

use anyhow::{bail, Context, Result};
use std::fmt::Write as _;
use std::path::Path;

use crate::json_output::{parse_json, JsonValue};

mod attribution;
mod join;
#[cfg(test)]
mod join_tests;
mod recipes;
mod render;

pub use join::join_frame_recipes;

/// High-bit flag marking cold-section native byte offsets (matching `x86-runtime`).
pub const COLD_OFF_BIT: u32 = 0x8000_0000;

/// One parsed native AOT site query (optionally carrying sample weight from a `pc-sample` log).
#[derive(Clone, Debug, PartialEq)]
pub struct PcSiteQuery {
    pub module: Option<String>,
    pub block_rva: u64,
    pub sub_off: u32,
    pub samples: Option<u64>,
    pub pct: Option<f64>,
}

fn parse_hex_or_dec_u64(raw: &str) -> Result<u64> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).with_context(|| format!("invalid hex integer {raw:?}"))
    } else if s.chars().all(|c| c.is_ascii_hexdigit())
        && s.chars().any(|c| matches!(c, 'a'..='f' | 'A'..='F'))
    {
        u64::from_str_radix(s, 16).with_context(|| format!("invalid hex integer {raw:?}"))
    } else {
        s.parse::<u64>()
            .or_else(|_| u64::from_str_radix(s, 16))
            .with_context(|| format!("invalid integer {raw:?}"))
    }
}

/// Parse a site specifier like `0x1040:hot+0x34`, `0x1040:cold+0x10`, or
/// `foo.exe+0x1040:hot+0x34`.
pub fn parse_site_spec(spec: &str) -> Result<PcSiteQuery> {
    let trimmed = spec.trim();
    let (lhs, rhs) = trimmed.rsplit_once(':').ok_or_else(|| {
        anyhow::anyhow!(
            "invalid --site {spec:?}: expected <block_rva>:<hot|cold>+0x<off> (e.g. 0x1000:hot+0x34)"
        )
    })?;
    let (module, rva_str) = if let Some((m, r)) = lhs.split_once('+') {
        (Some(m.trim().to_string()), r.trim())
    } else {
        (None, lhs.trim())
    };
    let block_rva = parse_hex_or_dec_u64(rva_str)?;
    let rhs_low = rhs.trim().to_ascii_lowercase();
    let (cold, off_str) = if let Some(rest) = rhs_low.strip_prefix("hot+") {
        (false, rest)
    } else if let Some(rest) = rhs_low.strip_prefix("cold+") {
        (true, rest)
    } else {
        bail!("invalid site offset {rhs:?} in {spec:?}: expected hot+0x.. or cold+0x..");
    };
    let off = parse_hex_or_dec_u64(off_str)?;
    if off > 0x7fff_ffff {
        bail!("native offset {off:#x} exceeds 31-bit sub_off range in {spec:?}");
    }
    let sub_off = (off as u32) | if cold { COLD_OFF_BIT } else { 0 };
    Ok(PcSiteQuery { module, block_rva, sub_off, samples: None, pct: None })
}

/// Parse `block_detail` rows from a `pc-sample-*.txt` log file (supporting both legacy
/// `PCT% (COUNT) module+0xRVA hot+0xOFF` and enriched rows with appended `-> ...` columns).
pub fn parse_pc_sample_block_details(
    text: &str,
    module_filter: Option<&str>,
    limit: usize,
) -> Vec<PcSiteQuery> {
    let mut in_detail = false;
    let mut out = Vec::new();
    let mut header_total_samples: Option<u64> = None;
    let filter_low = module_filter.map(|s| s.to_ascii_lowercase());
    for line in text.lines() {
        let t = line.trim();
        // Parse header total samples: "# pc sample: 104s at 125 Hz, 10363 sweeps, 43047 running-thread samples"
        if header_total_samples.is_none() && t.starts_with("# pc sample:") {
            if let Some(before) = t.split("running-thread samples").next() {
                if let Some(num_tok) = before.split_whitespace().last() {
                    if let Ok(n) = num_tok.trim_end_matches(',').parse::<u64>() {
                        if n > 0 {
                            header_total_samples = Some(n);
                        }
                    }
                }
            }
            continue;
        }
        // Standard `pc-sample-*.txt` TSV line:
        //   block_detail\t<module>\t0x<block_rva>\t<hot|cold>+0x<off>\t<samples>[\t...]
        if let Some(rest) = line.strip_prefix("block_detail\t") {
            let mut cols = rest.split('\t');
            let (Some(mod_name), Some(rva_s), Some(site_tok), Some(cnt_s)) =
                (cols.next(), cols.next(), cols.next(), cols.next())
            else {
                continue;
            };
            if let Some(ref flt) = filter_low {
                if !mod_name.to_ascii_lowercase().contains(flt) {
                    continue;
                }
            }
            let Ok(block_rva) = parse_hex_or_dec_u64(rva_s) else {
                continue;
            };
            let site_low = site_tok.to_ascii_lowercase();
            let (cold, off_s) = if let Some(s) = site_low.strip_prefix("hot+") {
                (false, s)
            } else if let Some(s) = site_low.strip_prefix("cold+") {
                (true, s)
            } else {
                continue;
            };
            let Ok(off) = parse_hex_or_dec_u64(off_s) else {
                continue;
            };
            if off > 0x7fff_ffff {
                continue;
            }
            let samples = cnt_s.trim().parse::<u64>().ok();
            let pct = match (samples, header_total_samples) {
                (Some(s), Some(tot)) if tot > 0 => Some(s as f64 * 100.0 / tot as f64),
                _ => None,
            };
            out.push(PcSiteQuery {
                module: Some(mod_name.to_string()),
                block_rva,
                sub_off: (off as u32) | if cold { COLD_OFF_BIT } else { 0 },
                samples,
                pct,
            });
            if limit > 0 && out.len() >= limit {
                break;
            }
            continue;
        }
        if t == "block_detail:" {
            in_detail = true;
            continue;
        }
        if !in_detail {
            continue;
        }
        if t.is_empty() || (!line.starts_with(' ') && !line.starts_with('\t')) {
            if !t.is_empty() {
                in_detail = false;
            }
            continue;
        }
        // Summary format: " 4.0% (  849) mod.exe+0x1040 hot+0x34 ..."
        let Some((pct_part, rest)) = t.split_once('%') else {
            continue;
        };
        let pct = pct_part.trim().parse::<f64>().ok();
        let rest = rest.trim();
        let Some(after_lparen) = rest.strip_prefix('(') else {
            continue;
        };
        let Some((cnt_part, after_rparen)) = after_lparen.split_once(')') else {
            continue;
        };
        let samples = cnt_part.trim().parse::<u64>().ok();
        let mut toks = after_rparen.split_whitespace();
        let (Some(mod_rva), Some(site_tok)) = (toks.next(), toks.next()) else {
            continue;
        };
        let Some((mod_name, rva_s)) = mod_rva.rsplit_once('+') else {
            continue;
        };
        if let Some(ref flt) = filter_low {
            if !mod_name.to_ascii_lowercase().contains(flt) {
                continue;
            }
        }
        let Ok(block_rva) = parse_hex_or_dec_u64(rva_s) else {
            continue;
        };
        let site_low = site_tok.to_ascii_lowercase();
        let (cold, off_s) = if let Some(s) = site_low.strip_prefix("hot+") {
            (false, s)
        } else if let Some(s) = site_low.strip_prefix("cold+") {
            (true, s)
        } else {
            continue;
        };
        let Ok(off) = parse_hex_or_dec_u64(off_s) else {
            continue;
        };
        if off > 0x7fff_ffff {
            continue;
        }
        out.push(PcSiteQuery {
            module: Some(mod_name.to_string()),
            block_rva,
            sub_off: (off as u32) | if cold { COLD_OFF_BIT } else { 0 },
            samples,
            pct,
        });
        if limit > 0 && out.len() >= limit {
            break;
        }
    }
    out
}

/// Format an offline `pc-map` inspection result on `aarch64-apple-darwin` into human text and
/// structured JSON.
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub fn inspect_aot_sites(
    aot_path: &Path,
    pe_path: Option<&Path>,
    queries: &[PcSiteQuery],
) -> Result<(x86_runtime::pc_map::AotModuleIdentity, Vec<(PcSiteQuery, x86_runtime::pc_map::ResolvedPcSite)>)> {
    let raw_q: Vec<(u64, u32)> = queries.iter().map(|q| (q.block_rva, q.sub_off)).collect();
    let (id, sites) = x86_runtime::pc_map::inspect_aot_file_sites(aot_path, pe_path, &raw_q)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut paired = Vec::with_capacity(sites.len());
    for (q, s) in queries.iter().cloned().zip(sites.into_iter()) {
        paired.push((q, s));
    }
    Ok((id, paired))
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub fn format_pc_map_text(
    id: &x86_runtime::pc_map::AotModuleIdentity,
    rows: &[(PcSiteQuery, x86_runtime::pc_map::ResolvedPcSite)],
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "=== AOT Native PC -> Guest Instruction Map ===");
    let _ = writeln!(
        out,
        "AOT Image : {} (module={})",
        id.aot_file, id.module
    );
    let _ = writeln!(
        out,
        "Identity  : key={:016x} ver={} image_hash={:016x}:{:016x} base={:#x} size={:#x}",
        id.key_id, id.format_version, id.image_hash[0], id.image_hash[1], id.image_base, id.image_size
    );
    let _ = writeln!(
        out,
        "Codegen   : codegen_hash={:016x} knobs={:016x}",
        id.codegen_hash, id.knobs
    );
    if rows.is_empty() {
        let _ = writeln!(out, "(no sites requested; pass --site 0xRVA:hot+0xOFF or --pc-sample FILE)");
        return out;
    }
    let _ = writeln!(out, "\nMapped Sites ({}):", rows.len());
    for (q, s) in rows {
        let wt = match (q.pct, q.samples) {
            (Some(p), Some(n)) => format!("{p:5.1}% ({n:5}) "),
            (None, Some(n)) => format!("({n:5}) "),
            _ => String::new(),
        };
        let guest = match s.guest_rva {
            Some(rva) => format!("{rva:#x} (+{}B, op#{}) {}", s.guest_len, s.op_index.unwrap_or(0), s.guest_form),
            None => format!(
                "{} ({})",
                s.span_kind.map_or("unknown", |k| k.as_str()),
                s.guest_form
            ),
        };
        let arm = s
            .arm64_word
            .map_or_else(|| "-".to_string(), |w| format!("{w:08x}"));
        let _ = writeln!(
            out,
            "  {wt}{}+{:#x} {} [{}] -> {} [{}] arm64={} source={}",
            id.module,
            s.block_rva,
            s.site_tag(),
            s.span_tag(),
            guest,
            s.guest_code,
            arm,
            s.source.as_str(),
        );
    }
    out
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub fn pc_map_data_json(
    id: &x86_runtime::pc_map::AotModuleIdentity,
    rows: &[(PcSiteQuery, x86_runtime::pc_map::ResolvedPcSite)],
) -> JsonValue {
    let identity_obj = JsonValue::Object(vec![
        ("module".into(), JsonValue::Str(id.module.clone())),
        ("aot_file".into(), JsonValue::Str(id.aot_file.clone())),
        ("key_id".into(), JsonValue::Str(format!("{:016x}", id.key_id))),
        ("format_version".into(), JsonValue::UInt(id.format_version as u64)),
        (
            "image_hash".into(),
            JsonValue::Str(format!("{:016x}:{:016x}", id.image_hash[0], id.image_hash[1])),
        ),
        ("image_base".into(), JsonValue::Str(format!("{:#x}", id.image_base))),
        ("image_size".into(), JsonValue::Str(format!("{:#x}", id.image_size))),
        ("codegen_hash".into(), JsonValue::Str(format!("{:016x}", id.codegen_hash))),
        ("knobs".into(), JsonValue::Str(format!("{:016x}", id.knobs))),
    ]);
    let site_items: Vec<JsonValue> = rows
        .iter()
        .map(|(q, s)| {
            JsonValue::Object(vec![
                ("block_rva".into(), JsonValue::Str(format!("{:#x}", s.block_rva))),
                ("site_tag".into(), JsonValue::Str(s.site_tag())),
                ("span_tag".into(), JsonValue::Str(s.span_tag())),
                (
                    "span_kind".into(),
                    JsonValue::Str(s.span_kind.map_or("unknown", |k| k.as_str()).to_string()),
                ),
                (
                    "guest_rva".into(),
                    s.guest_rva
                        .map_or(JsonValue::Null, |r| JsonValue::Str(format!("{r:#x}"))),
                ),
                ("guest_len".into(), JsonValue::UInt(s.guest_len as u64)),
                (
                    "op_index".into(),
                    s.op_index
                        .map_or(JsonValue::Null, |v| JsonValue::UInt(v as u64)),
                ),
                ("guest_count".into(), JsonValue::UInt(s.guest_count as u64)),
                ("guest_form".into(), JsonValue::Str(s.guest_form.clone())),
                ("guest_code".into(), JsonValue::Str(s.guest_code.clone())),
                (
                    "arm64_word".into(),
                    s.arm64_word
                        .map_or(JsonValue::Null, |w| JsonValue::Str(format!("{w:08x}"))),
                ),
                ("map_source".into(), JsonValue::Str(s.source.as_str().to_string())),
                (
                    "samples".into(),
                    q.samples.map_or(JsonValue::Null, JsonValue::UInt),
                ),
                ("pct".into(), q.pct.map_or(JsonValue::Null, JsonValue::Float)),
            ])
        })
        .collect();
    JsonValue::Object(vec![
        ("identity".into(), identity_obj),
        ("site_count".into(), JsonValue::UInt(site_items.len() as u64)),
        ("sites".into(), JsonValue::Array(site_items)),
    ])
}

/// Options for rendering a `port-runner --frame-breakdown` JSON report via `port-factory frame-report`.
#[derive(Clone, Debug)]
pub struct FrameReportOptions {
    pub frame: Option<u64>,
    pub top: usize,
}

impl Default for FrameReportOptions {
    fn default() -> Self {
        Self { frame: None, top: 12 }
    }
}

/// Parse a `port-runner --frame-breakdown` JSON file.
pub fn load_breakdown_json(path: &Path) -> Result<JsonValue> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("read frame breakdown {}", path.display()))?;
    parse_breakdown_json(&raw, &path.display().to_string())
}

pub fn parse_breakdown_json(raw: &str, label: &str) -> Result<JsonValue> {
    let v = parse_json(raw).map_err(|e| anyhow::anyhow!("parse {label}: {e}"))?;
    if v.get("present_pacing").is_none() || v.get("window").is_none() {
        bail!("{label}: missing `window`/`present_pacing` (not a --frame-breakdown JSON)");
    }
    Ok(v)
}

fn field<'a>(v: &'a JsonValue, key: &str) -> &'a JsonValue {
    v.get(key).unwrap_or(&JsonValue::Null)
}

fn array<'a>(v: &'a JsonValue, key: &str) -> &'a [JsonValue] {
    field(v, key).as_array().unwrap_or(&[])
}

fn number(v: &JsonValue, key: &str) -> Option<f64> {
    field(v, key).as_f64().filter(|n| n.is_finite() && *n >= 0.)
}

fn optional(n: Option<f64>) -> JsonValue {
    n.map_or(JsonValue::Null, JsonValue::Float)
}

fn s_or<'a>(v: Option<&'a JsonValue>, d: &'a str) -> &'a str {
    v.and_then(JsonValue::as_str).unwrap_or(d)
}

fn f_or(v: Option<&JsonValue>, d: f64) -> f64 {
    v.and_then(JsonValue::as_f64).unwrap_or(d)
}

fn u_or(v: Option<&JsonValue>, d: u64) -> u64 {
    v.and_then(JsonValue::as_u64).unwrap_or(d)
}

fn b_or(v: Option<&JsonValue>, d: bool) -> bool {
    v.and_then(JsonValue::as_bool).unwrap_or(d)
}

/// Render an actionable human-readable correlated CPU/GPU/pipeline report from a
/// `--frame-breakdown` JSON document.
pub fn format_frame_report(doc: &JsonValue, opts: &FrameReportOptions) -> String {
    format_frame_report_with_join(doc, opts, None)
}

/// Render the correlated report with an optional [join_frame_recipes] result for the same scope.
pub fn format_frame_report_with_join(
    doc: &JsonValue,
    opts: &FrameReportOptions,
    join: Option<&JsonValue>,
) -> String {
    let mut out = String::with_capacity(4096);
    let target = doc.get("target");
    let win = doc.get("window");
    let lim = doc.get("limiter");
    let pace = doc.get("present_pacing");
    let jit = doc.get("jit_aot");

    let _ = writeln!(out, "=== Correlated CPU/GPU Frame Report ===");
    let _ = writeln!(
        out,
        "Target   : {} | Clock: {} (origin={} ns)",
        s_or(target.and_then(|t| t.get("exe")), "<unknown>"),
        s_or(doc.get("clock_domain"), "unknown"),
        u_or(doc.get("clock_origin_ns"), 0),
    );
    let _ = writeln!(
        out,
        "Window   : frames {}..={} ({} frames, {:.1} ms wall) | FPS: {:.2}",
        u_or(win.and_then(|w| w.get("first_frame")), 0),
        u_or(win.and_then(|w| w.get("last_frame")), 0),
        u_or(win.and_then(|w| w.get("frame_count")), 0),
        f_or(win.and_then(|w| w.get("wall_ms_total")), 0.0),
        f_or(win.and_then(|w| w.get("fps")), 0.0),
    );
    let _ = writeln!(
        out,
        "Limiter  : [{}] {}",
        s_or(lim.and_then(|l| l.get("primary")), "unknown"),
        s_or(lim.and_then(|l| l.get("detail")), ""),
    );
    if let Some(p) = pace {
        let dt = p.get("dt_ms");
        let pres = p.get("present_ms");
        let gpu = p.get("gpu_busy_ms");
        let _ = writeln!(
            out,
            "Pacing   : dt mean={:.2} p50={:.2} p95={:.2} p99={:.2} max={:.2} ms (hitches >=25ms: {}, >=50ms: {})",
            f_or(dt.and_then(|x| x.get("mean")), 0.0),
            f_or(dt.and_then(|x| x.get("p50")), 0.0),
            f_or(dt.and_then(|x| x.get("p95")), 0.0),
            f_or(dt.and_then(|x| x.get("p99")), 0.0),
            f_or(dt.and_then(|x| x.get("max")), 0.0),
            u_or(p.get("hitches_25ms"), 0),
            u_or(p.get("hitches_50ms"), 0),
        );
        let _ = writeln!(
            out,
            "           present mean={:.2} max={:.2} ms | gpu_busy mean={:.2} max={:.2} ms",
            f_or(pres.and_then(|x| x.get("mean")), 0.0),
            f_or(pres.and_then(|x| x.get("max")), 0.0),
            f_or(gpu.and_then(|x| x.get("mean")), 0.0),
            f_or(gpu.and_then(|x| x.get("max")), 0.0),
        );
    }
    if let Some(j) = jit {
        let traps = u_or(j.get("lse2_traps_total"), 0);
        let _ = writeln!(
            out,
            "CPU/AOT  : aot_hit={:.4}% aot_misses={} jit_compiles={} ({:.2} ms) lse2_traps={} (patched={} repeat={})",
            f_or(j.get("aot_hit_pct"), 0.0),
            u_or(j.get("aot_misses"), 0),
            u_or(j.get("jit_compiles"), 0),
            f_or(j.get("jit_compile_ms_total"), 0.0),
            traps,
            u_or(j.get("lse2_patched_total"), 0),
            u_or(j.get("lse2_repeat_total"), 0),
        );
    }

    // 1. CPU mapped hot sites
    if let Some(cp) = doc.get("cpu_profile").filter(|v| !v.is_null()) {
        let _ = writeln!(
            out,
            "\n[CPU Mapped Hot Sites] rate={} Hz sweeps={} samples={} (aot={} host={} other={})",
            u_or(cp.get("rate_hz"), 0),
            u_or(cp.get("sweeps"), 0),
            u_or(cp.get("total_samples"), 0),
            u_or(cp.get("aot_samples"), 0),
            u_or(cp.get("host_samples"), 0),
            u_or(cp.get("other_samples"), 0),
        );
        if let Some(mods) = cp.get("aot_modules").and_then(JsonValue::as_array) {
            for m in mods {
                let _ = writeln!(
                    out,
                    "  image {} file={} key={} ver={} img={} cg={} knobs={}",
                    s_or(m.get("module"), "?"),
                    s_or(m.get("aot_file"), "?"),
                    s_or(m.get("key_id"), "?"),
                    u_or(m.get("format_version"), 0),
                    s_or(m.get("image_hash"), "?"),
                    s_or(m.get("codegen_hash"), "?"),
                    s_or(m.get("knobs"), "?"),
                );
            }
        }
        if let Some(sites) = cp.get("top_sites").and_then(JsonValue::as_array) {
            for site in sites.iter().take(opts.top) {
                let guest = match site.get("guest_rva").and_then(JsonValue::as_str) {
                    Some(rva) => format!(
                        "{rva} ({}) [{}]",
                        s_or(site.get("guest_form"), "?"),
                        s_or(site.get("guest_code"), "?")
                    ),
                    None => format!(
                        "{} ({})",
                        s_or(site.get("span_kind"), "?"),
                        s_or(site.get("guest_form"), "?")
                    ),
                };
                let _ = writeln!(
                    out,
                    "  {:5.1}% ({:5}) {}+{} {} [{}] -> {} arm64={} src={}",
                    f_or(site.get("pct"), 0.0),
                    u_or(site.get("samples"), 0),
                    s_or(site.get("module"), "?"),
                    s_or(site.get("block_rva"), "?"),
                    s_or(site.get("site_tag"), "?"),
                    s_or(site.get("span_tag"), "?"),
                    guest,
                    s_or(site.get("arm64_word"), "-"),
                    s_or(site.get("map_source"), "?"),
                );
            }
        }
    }

    // 2. GPU multi-shader encoder groups + per-contributor rollup
    if let Some(join) = join {
        render::write_join(&mut out, doc, join, opts.top);
    } else if let Some(gp) = doc.get("gpu_passes").filter(|v| !v.is_null()) {
        let _ = writeln!(
            out,
            "\n[GPU Passes] resolution={} busy={:.3} ms/f mixed_encoders={:.1}/f ({:.3} ms/f)",
            s_or(gp.get("timing_resolution"), "encoder_boundary"),
            f_or(gp.get("busy_ms"), 0.0),
            f_or(gp.get("mixed_encoder_count_per_frame"), 0.0),
            f_or(gp.get("mixed_encoder_dur_ms"), 0.0),
        );
        if let Some(shaders) = gp.get("top_shaders").and_then(JsonValue::as_array) {
            for sh in shaders.iter().take(opts.top) {
                let mixed = b_or(sh.get("mixed"), false);
                let attr = s_or(sh.get("attribution"), if mixed { "mixed_encoder" } else { "exclusive" });
                let key_lbl = if mixed {
                    format!(
                        "mixed:{} ({} contribs)",
                        s_or(sh.get("group_key"), "0"),
                        u_or(sh.get("contributor_count"), 0)
                    )
                } else {
                    let tag = sh
                        .get("tag")
                        .and_then(JsonValue::as_str)
                        .map_or(String::new(), |t| format!(" [{t}]"));
                    format!("{}{tag}", s_or(sh.get("shader_key"), "0"))
                };
                let _ = writeln!(
                    out,
                    "  {:6.3} ms/f ({:4.1}%) {:<7} {:<30} n/f={:4.1} draws={:.1} disp={:.1} icb={:.1} [{attr}]",
                    f_or(sh.get("dur_ms"), 0.0),
                    f_or(sh.get("pct"), 0.0),
                    s_or(sh.get("kind"), "?"),
                    key_lbl,
                    f_or(sh.get("count_per_frame"), 0.0),
                    f_or(sh.get("draws"), 0.0),
                    f_or(sh.get("dispatches"), 0.0),
                    f_or(sh.get("icb"), 0.0),
                );
                if mixed {
                    if let Some(contribs) = sh.get("contributors").and_then(JsonValue::as_array) {
                        for c in contribs.iter().take(8) {
                            let ck = c.get("key");
                            let v = ck.and_then(|k| k.get("variant"));
                            let _ = writeln!(
                                out,
                                "      - {} ({}) draws={:.1} disp={:.1} icb={:.1} recipe={} dev={} tbuf_gen={} icb_on={}",
                                s_or(ck.and_then(|k| k.get("tag")), s_or(ck.and_then(|k| k.get("shader_key")), "?")),
                                s_or(ck.and_then(|k| k.get("pso_kind")), "?"),
                                f_or(c.get("draws"), 0.0),
                                f_or(c.get("dispatches"), 0.0),
                                f_or(c.get("icb"), 0.0),
                                s_or(ck.and_then(|k| k.get("portable_recipe_key")), "null"),
                                s_or(ck.and_then(|k| k.get("device_key")), "null"),
                                u_or(v.and_then(|x| x.get("tbuf_spec_gen")), 0),
                                b_or(v.and_then(|x| x.get("icb_enabled")), false),
                            );
                        }
                    }
                }
            }
        }
        if let Some(contribs) = gp.get("by_contributor").and_then(JsonValue::as_array) {
            if !contribs.is_empty() {
                let _ = writeln!(out, "  Per-contributor exclusive vs mixed-encoder bounds:");
                for c in contribs.iter().take(opts.top) {
                    let ck = c.get("key");
                    let _ = writeln!(
                        out,
                        "    {} ({:<9}) excl={:6.3}ms/f mixed_bound={:6.3}ms/f draws/f={:.1} disp/f={:.1} icb/f={:.1}",
                        s_or(ck.and_then(|k| k.get("tag")), s_or(ck.and_then(|k| k.get("shader_key")), "?")),
                        s_or(ck.and_then(|k| k.get("pso_kind")), "?"),
                        f_or(c.get("exclusive_dur_ms"), 0.0),
                        f_or(c.get("mixed_encoder_dur_ms"), 0.0),
                        f_or(c.get("total_draws_per_frame"), 0.0),
                        f_or(c.get("total_dispatches_per_frame"), 0.0),
                        f_or(c.get("total_icb_per_frame"), 0.0),
                    );
                }
            }
        }
    }

    // 3. Pipeline lifecycle (critical vs worker)
    if let Some(pl) = doc.get("pipeline_lifecycle").filter(|v| !v.is_null()) {
        let _ = writeln!(
            out,
            "\n[Pipeline Lifecycle] builds={} first_uses={} (compiled={} archive_hit={} mem_hit={} in_flight_wait={} tbuf_respec={} lazy_icb={})",
            u_or(pl.get("in_window_builds"), 0),
            u_or(pl.get("in_window_first_uses"), 0),
            u_or(pl.get("compiled_count"), 0),
            u_or(pl.get("archive_hit_count"), 0),
            u_or(pl.get("memory_hit_count"), 0),
            u_or(pl.get("in_flight_wait_count"), 0),
            u_or(pl.get("tbuf_respec_count"), 0),
            u_or(pl.get("lazy_icb_count"), 0),
        );
        let _ = writeln!(
            out,
            "  critical: builds={} compiled={} ({:.2} ms) wait={:.2} ms tbuf_respecs={} lazy_icbs={}",
            u_or(pl.get("critical_builds"), 0),
            u_or(pl.get("critical_compiled"), 0),
            f_or(pl.get("critical_compile_ms"), 0.0),
            f_or(pl.get("critical_wait_ms"), 0.0),
            u_or(pl.get("critical_tbuf_respecs"), 0),
            u_or(pl.get("critical_lazy_icbs"), 0),
        );
        let _ = writeln!(
            out,
            "  worker  : builds={} compiled={} ({:.2} ms) archive_hits={}",
            u_or(pl.get("worker_builds"), 0),
            u_or(pl.get("worker_compiled"), 0),
            f_or(pl.get("worker_compile_ms"), 0.0),
            u_or(pl.get("worker_archive_hits"), 0),
        );
        if let Some(evs) = pl.get("events").and_then(JsonValue::as_array) {
            for ev in evs.iter().take(opts.top) {
                let ck = ev.get("contributor");
                let fu = ev.get("first_use").filter(|v| !v.is_null());
                let fu_s = match fu {
                    Some(x) => format!(
                        "first_use=f{} q{} L{} (+{:.2}ms)",
                        u_or(x.get("frame"), 0),
                        u_or(x.get("queue"), 0),
                        u_or(x.get("list_ord"), 0),
                        f_or(x.get("ready_to_first_use_ms"), 0.0)
                    ),
                    None => "first_use=none".to_string(),
                };
                let _ = writeln!(
                    out,
                    "  [{}] {} {} {} req=f{} ready=f{} total={:.1}us compile={:.1}us wait={:.1}us role={} {fu_s}",
                    s_or(ev.get("path_class"), "?"),
                    s_or(ev.get("reason"), "?"),
                    s_or(ev.get("outcome"), "?"),
                    s_or(ck.and_then(|k| k.get("shader_key")), "?"),
                    u_or(ev.get("request_frame"), 0),
                    u_or(ev.get("ready_frame"), 0),
                    f_or(ev.get("total_us"), 0.0),
                    f_or(ev.get("compile_us"), 0.0),
                    f_or(ev.get("wait_us"), 0.0),
                    s_or(ev.get("caller_role"), "?"),
                );
            }
        }
    }

    // 4. Correlated frames (filtered by --frame N if requested)
    if let Some(cfs) = doc.get("correlated_frames").and_then(JsonValue::as_array) {
        let filtered: Vec<&JsonValue> = cfs
            .iter()
            .filter(|cf| opts.frame.is_none_or(|f| u_or(cf.get("frame"), 0) == f))
            .take(if opts.frame.is_some() { 1 } else { opts.top.min(8) })
            .collect();
        if !filtered.is_empty() {
            let _ = writeln!(out, "\n[Correlated Frame Timeline]");
            for cf in filtered {
                let fr = u_or(cf.get("frame"), 0);
                let _ = writeln!(
                    out,
                    "  Frame {} [ts={}..{} ns] dt={:.2}ms present={:.2}ms gpu_busy={:.2}ms cs_enc={:.2}ms lse2={} (patched={} repeat={})",
                    fr,
                    u_or(cf.get("host_start_ts_ns"), 0),
                    u_or(cf.get("host_end_ts_ns"), 0),
                    f_or(cf.get("dt_ms"), 0.0),
                    f_or(cf.get("present_ms"), 0.0),
                    f_or(cf.get("gpu_busy_ms"), 0.0),
                    f_or(cf.get("cs_encode_ms"), 0.0),
                    u_or(cf.get("lse2_traps"), 0),
                    u_or(cf.get("lse2_patched"), 0),
                    u_or(cf.get("lse2_repeat"), 0),
                );
                if let Some(cpu) = cf.get("cpu").filter(|v| !v.is_null()) {
                    let _ = writeln!(
                        out,
                        "    CPU samples={} (aot={} host={} sweeps={})",
                        u_or(cpu.get("total_samples"), 0),
                        u_or(cpu.get("aot_samples"), 0),
                        u_or(cpu.get("host_samples"), 0),
                        u_or(cpu.get("sweeps"), 0),
                    );
                    if let Some(sites) = cpu.get("top_sites").and_then(JsonValue::as_array) {
                        for s in sites.iter().take(4) {
                            let _ = writeln!(
                                out,
                                "      cpu: {} ({:.1}%) {}+{} {} -> {} ({})",
                                u_or(s.get("samples"), 0),
                                f_or(s.get("pct"), 0.0),
                                s_or(s.get("module"), "?"),
                                s_or(s.get("block_rva"), "?"),
                                s_or(s.get("site_tag"), "?"),
                                s_or(s.get("guest_rva"), s_or(s.get("span_kind"), "?")),
                                s_or(s.get("guest_form"), "?"),
                            );
                        }
                    }
                }
                if let Some(subs) = cf.get("gpu_submits").and_then(JsonValue::as_array) {
                    for sub in subs.iter().take(6) {
                        let enc_n = sub
                            .get("encoders")
                            .and_then(JsonValue::as_array)
                            .map_or(0, |a| a.len());
                        let _ = writeln!(
                            out,
                            "    GPU submit#{} L{} q{} w{} ecl={} commit={} gpu={}..{} busy={:.1}us gap={:.1}us ({} encoders)",
                            u_or(sub.get("submit_seq"), 0),
                            u_or(sub.get("list_ord"), 0),
                            u_or(sub.get("queue"), 0),
                            u_or(sub.get("wait"), 0),
                            u_or(sub.get("ecl_ts_ns"), 0),
                            u_or(sub.get("commit_ts_ns"), 0),
                            u_or(sub.get("gpu_start_ts_ns"), 0),
                            u_or(sub.get("gpu_end_ts_ns"), 0),
                            f_or(sub.get("gpu_busy_us"), 0.0),
                            f_or(sub.get("list_gap_us"), 0.0),
                            enc_n,
                        );
                    }
                }
                if let Some(pevs) = cf.get("pipeline_events").and_then(JsonValue::as_array) {
                    for pe in pevs.iter().take(6) {
                        let _ = writeln!(
                            out,
                            "    PSO [{}] {} {} total={:.1}us compile={:.1}us role={}",
                            s_or(pe.get("path_class"), "?"),
                            s_or(pe.get("reason"), "?"),
                            s_or(pe.get("outcome"), "?"),
                            f_or(pe.get("total_us"), 0.0),
                            f_or(pe.get("compile_us"), 0.0),
                            s_or(pe.get("caller_role"), "?"),
                        );
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_spec_and_pc_sample_block_detail_parsing() {
        let q1 = parse_site_spec("0x1040:hot+0x34").unwrap();
        assert_eq!(q1.block_rva, 0x1040);
        assert_eq!(q1.sub_off, 0x34);

        let q2 = parse_site_spec("synth.exe+0x1000:cold+0x18").unwrap();
        assert_eq!(q2.module.as_deref(), Some("synth.exe"));
        assert_eq!(q2.block_rva, 0x1000);
        assert_eq!(q2.sub_off, COLD_OFF_BIT | 0x18);

        assert!(parse_site_spec("0x1000").is_err());
        assert!(parse_site_spec("0x1000:mid+0x4").is_err());

        let sample_txt = "\
pc-sample: 100 samples
block_detail:
   4.0% (  849) app.exe+0x1040 hot+0x34
   2.2% (  464) app.exe+0x2080 hot+0x24 [hot[0x18..0x30]] -> 0x2088 (movups xmm0, [rsi])
   0.5% (   12) other.dll+0x1000 cold+0x10
host:
  10.0% (  200) foo
";
        let rows = parse_pc_sample_block_details(sample_txt, Some("app.exe"), 10);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].block_rva, 0x1040);
        assert_eq!(rows[0].sub_off, 0x34);
        assert_eq!(rows[0].samples, Some(849));
        assert_eq!(rows[1].block_rva, 0x2080);
        assert_eq!(rows[1].sub_off, 0x24);

        let tsv_txt = "\
# pc sample: 104s at 125 Hz, 10363 sweeps, 20000 running-thread samples
block_detail\tapp.exe\t0x1000\thot+0x30\t952
block_detail\tapp.exe\t0x2000\tcold+0x14\t100\tguest_rva=0x2008\tspan=cold[0x10..0x20]
block_detail\tother.dll\t0x3000\thot+0x4\t50
";
        let tsv_rows = parse_pc_sample_block_details(tsv_txt, Some("app.exe"), 10);
        assert_eq!(tsv_rows.len(), 2);
        assert_eq!(tsv_rows[0].block_rva, 0x1000);
        assert_eq!(tsv_rows[0].sub_off, 0x30);
        assert_eq!(tsv_rows[0].samples, Some(952));
        assert!((tsv_rows[0].pct.unwrap() - 4.76).abs() < 1e-6);
        assert_eq!(tsv_rows[1].block_rva, 0x2000);
        assert_eq!(tsv_rows[1].sub_off, 0x14 | COLD_OFF_BIT);
    }

    #[test]
    fn frame_report_parses_and_renders_correlated_breakdown() {
        let raw = r#"{
          "schema_version": 1,
          "clock_domain": "mach_absolute_time_ns",
          "clock_origin_ns": 1000000,
          "target": {"exe": "synth.exe", "game_dir": "/tmp", "manifest": ""},
          "window": {"first_frame": 10, "last_frame": 11, "frame_count": 2, "wall_ms_total": 40.0, "fps": 50.0},
          "limiter": {"primary": "gpu_bound", "detail": "mixed compute encoder"},
          "present_pacing": {
            "dt_ms": {"mean": 20.0, "p50": 20.0, "p95": 25.0, "p99": 25.0, "min": 15.0, "max": 25.0},
            "present_ms": {"mean": 1.0, "max": 1.5},
            "gpu_busy_ms": {"mean": 18.0, "max": 22.0},
            "hitches_25ms": 1,
            "hitches_50ms": 0
          },
          "jit_aot": {"aot_hit_pct": 99.9, "aot_misses": 0, "jit_compiles": 0, "jit_compile_ms_total": 0.0, "lse2_traps_total": 2, "lse2_patched_total": 1, "lse2_repeat_total": 1},
          "gpu_passes": {
            "timing_resolution": "encoder_boundary",
            "busy_ms": 2.15,
            "mixed_encoder_count_per_frame": 1.0,
            "mixed_encoder_dur_ms": 2.15,
            "top_shaders": [{
              "kind": "compute",
              "shader_key": "0000000000000000",
              "group_key": "1234567890abcdef",
              "mixed": true,
              "attribution": "mixed_encoder",
              "contributor_count": 2,
              "dur_ms": 2.15,
              "pct": 100.0,
              "count_per_frame": 1.0,
              "draws": 0.0,
              "dispatches": 61.0,
              "icb": 0.0,
              "contributors": [{
                "contrib_id": 13,
                "key": {"shader_key": "aaaa", "pso_kind": "compute", "portable_recipe_key": "0001", "device_key": "0002", "variant": {"tbuf_spec_gen": 1, "icb_enabled": false}},
                "draws": 0.0, "dispatches": 40.0, "icb": 0.0
              }]
            }],
            "by_contributor": []
          },
          "cpu_profile": {
            "rate_hz": 125, "sweeps": 10, "total_samples": 20, "aot_samples": 18, "host_samples": 2, "other_samples": 0,
            "aot_modules": [],
            "top_sites": [{
              "module": "synth.exe", "block_rva": "0x1000", "site_tag": "hot+0x34", "span_tag": "hot[0x30..0x40]",
              "span_kind": "guest_op", "guest_rva": "0x1005", "guest_form": "lock cmpxchg [rcx], edx",
              "guest_code": "Cmpxchg_rm32_r32", "arm64_word": "88eafc08", "map_source": "aot_retranslate_verified",
              "samples": 12, "pct": 60.0
            }]
          },
          "pipeline_lifecycle": {
            "in_window_builds": 2, "in_window_first_uses": 2, "compiled_count": 2, "archive_hit_count": 0,
            "memory_hit_count": 0, "in_flight_wait_count": 0, "tbuf_respec_count": 1, "lazy_icb_count": 0,
            "critical_builds": 1, "critical_compiled": 1, "critical_compile_ms": 0.9, "critical_wait_ms": 0.0,
            "critical_tbuf_respecs": 1, "critical_lazy_icbs": 0,
            "worker_builds": 1, "worker_compiled": 1, "worker_compile_ms": 2.0, "worker_archive_hits": 0,
            "events": []
          },
          "correlated_frames": [{
            "frame": 11, "host_start_ts_ns": 2000000, "host_end_ts_ns": 27000000, "dt_ms": 25.0,
            "present_ms": 1.0, "gpu_busy_ms": 22.0, "cs_encode_ms": 1.5,
            "lse2_traps": 2, "lse2_patched": 1, "lse2_repeat": 1,
            "cpu": {"total_samples": 5, "aot_samples": 5, "host_samples": 0, "sweeps": 2, "top_sites": []},
            "gpu_submits": [{"submit_seq": 7, "list_ord": 0, "queue": 0, "wait": 0, "ecl_ts_ns": 3000000, "commit_ts_ns": 3100000, "gpu_start_ts_ns": 3200000, "gpu_end_ts_ns": 5350000, "gpu_busy_us": 2150.0, "list_gap_us": 0.0, "encoders": []}],
            "pipeline_events": []
          }]
        }"#;
        let doc = parse_breakdown_json(raw, "test.json").unwrap();
        let text = format_frame_report(&doc, &FrameReportOptions { frame: Some(11), top: 8 });
        assert!(text.contains("resolution=encoder_boundary"));
        assert!(text.contains("mixed:1234567890abcdef (2 contribs)"));
        assert!(text.contains("lock cmpxchg [rcx], edx"));
        assert!(text.contains("Frame 11"));
        assert!(text.contains("GPU submit#7"));
    }
}
