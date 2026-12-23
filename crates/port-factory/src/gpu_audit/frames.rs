//! Offline PNG frame-capture defect scanner (`frame-audit`).
//!
//! Uses a small pure-Rust PNG decoder built on the existing `flate2` dependency
//! (no extra crates). Detects:
//! - Temporal tile flicker across `>= 2` frames (catches intermittent black/dark
//!   tiles from compute-encoder races without requiring a golden image).
//! - Isolated black-tile outliers surrounded by bright neighbors.
//! - Flat / blank / single-channel-stuck frames.
//! - Saturated neon/magenta (`NaN`/uninitialized-HDR) tiles.
//! - Optional A/B tile-level & global PSNR/MAE diff against `--ref`.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use flate2::read::ZlibDecoder;

use super::{AuditReport, Finding, SectionSummary, Severity};
use crate::json_output::JsonValue;

#[derive(Debug, Clone)]
pub struct FrameAuditOptions {
    pub reference: Option<PathBuf>,
    pub tile_size: u32,
    pub flicker_thresh: f64,
    pub diff_thresh: f64,
    pub max_samples: usize,
}

impl Default for FrameAuditOptions {
    fn default() -> Self {
        Self {
            reference: None,
            tile_size: 64,
            flicker_thresh: 0.08,
            diff_thresh: 0.08,
            max_samples: 8,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RgbImage {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGB8 (`width * height * 3` bytes).
    pub rgb: Vec<u8>,
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (a, b, c) = (a as i32, b as i32, c as i32);
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

/// Decode a non-interlaced 8-bit Gray/GrayA/RGB/RGBA PNG into RGB8.
pub fn decode_png(bytes: &[u8]) -> Result<RgbImage> {
    if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        anyhow::bail!("not a PNG file");
    }
    let mut pos = 8usize;
    let (mut w, mut h) = (0u32, 0u32);
    let mut color_type = 0u8;
    let mut saw_ihdr = false;
    let mut idat = Vec::new();
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        let ty = &bytes[pos + 4..pos + 8];
        let start = pos + 8;
        let end = start.checked_add(len).context("PNG chunk overflow")?;
        if end + 4 > bytes.len() {
            anyhow::bail!("truncated PNG chunk");
        }
        let data = &bytes[start..end];
        match ty {
            b"IHDR" => {
                if data.len() != 13 {
                    anyhow::bail!("invalid IHDR length {}", data.len());
                }
                w = u32::from_be_bytes(data[0..4].try_into().unwrap());
                h = u32::from_be_bytes(data[4..8].try_into().unwrap());
                let bit_depth = data[8];
                color_type = data[9];
                let interlace = data[12];
                if bit_depth != 8 || interlace != 0 {
                    anyhow::bail!(
                        "unsupported PNG (bit_depth={bit_depth}, interlace={interlace}; expected 8-bit non-interlaced)"
                    );
                }
                if !matches!(color_type, 0 | 2 | 4 | 6) {
                    anyhow::bail!("unsupported PNG color_type={color_type}");
                }
                saw_ihdr = true;
            }
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => break,
            _ => {}
        }
        pos = end + 4;
    }
    if !saw_ihdr || w == 0 || h == 0 {
        anyhow::bail!("PNG missing valid IHDR");
    }
    let bpp = match color_type {
        0 => 1usize,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => unreachable!(),
    };
    let stride = (w as usize).checked_mul(bpp).context("PNG stride overflow")?;
    let expected = (stride + 1)
        .checked_mul(h as usize)
        .context("PNG size overflow")?;
    let mut decoder = ZlibDecoder::new(idat.as_slice());
    let mut raw = Vec::with_capacity(expected);
    decoder.read_to_end(&mut raw).context("PNG zlib inflate failed")?;
    if raw.len() < expected {
        anyhow::bail!("truncated PNG scanlines ({} < {expected})", raw.len());
    }
    let mut prev = vec![0u8; stride];
    let mut cur = vec![0u8; stride];
    let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
    for y in 0..h as usize {
        let row = &raw[y * (stride + 1)..(y + 1) * (stride + 1)];
        let filter = row[0];
        let src = &row[1..];
        match filter {
            0 => cur.copy_from_slice(src),
            1 => {
                for i in 0..stride {
                    let a = if i >= bpp { cur[i - bpp] } else { 0 };
                    cur[i] = src[i].wrapping_add(a);
                }
            }
            2 => {
                for i in 0..stride {
                    cur[i] = src[i].wrapping_add(prev[i]);
                }
            }
            3 => {
                for i in 0..stride {
                    let a = if i >= bpp { cur[i - bpp] as u16 } else { 0 };
                    let b = prev[i] as u16;
                    cur[i] = src[i].wrapping_add(((a + b) / 2) as u8);
                }
            }
            4 => {
                for i in 0..stride {
                    let a = if i >= bpp { cur[i - bpp] } else { 0 };
                    let b = prev[i];
                    let c = if i >= bpp { prev[i - bpp] } else { 0 };
                    cur[i] = src[i].wrapping_add(paeth(a, b, c));
                }
            }
            other => anyhow::bail!("unsupported PNG filter type {other}"),
        }
        match color_type {
            0 => {
                for &g in &cur {
                    rgb.extend_from_slice(&[g, g, g]);
                }
            }
            2 => rgb.extend_from_slice(&cur),
            4 => {
                for px in cur.chunks_exact(2) {
                    rgb.extend_from_slice(&[px[0], px[0], px[0]]);
                }
            }
            6 => {
                for px in cur.chunks_exact(4) {
                    rgb.extend_from_slice(&px[..3]);
                }
            }
            _ => unreachable!(),
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    Ok(RgbImage { width: w, height: h, rgb })
}

#[derive(Debug, Clone, Copy)]
struct TileStats {
    tx: u32,
    ty: u32,
    mean_rgb: [f64; 3],
    mean_luma: f64,
    max_ch: u8,
    neon_frac: f64,
}

fn compute_tiles(img: &RgbImage, tile: u32) -> (u32, u32, Vec<TileStats>) {
    let tile = tile.max(8);
    let cols = img.width / tile;
    let rows = img.height / tile;
    let mut out = Vec::with_capacity((cols * rows) as usize);
    let w = img.width as usize;
    for ty in 0..rows {
        for tx in 0..cols {
            let (mut sr, mut sg, mut sb) = (0u64, 0u64, 0u64);
            let mut max_ch = 0u8;
            let mut neon = 0u64;
            let y0 = (ty * tile) as usize;
            let x0 = (tx * tile) as usize;
            for dy in 0..tile as usize {
                let row = (y0 + dy) * w + x0;
                for dx in 0..tile as usize {
                    let o = (row + dx) * 3;
                    let (r, g, b) = (img.rgb[o], img.rgb[o + 1], img.rgb[o + 2]);
                    sr += r as u64;
                    sg += g as u64;
                    sb += b as u64;
                    max_ch = max_ch.max(r).max(g).max(b);
                    let is_magenta = r >= 250 && g <= 5 && b >= 250;
                    let is_cyan = r <= 5 && g >= 250 && b >= 250;
                    if is_magenta || is_cyan {
                        neon += 1;
                    }
                }
            }
            let n = (tile as f64) * (tile as f64);
            let mr = sr as f64 / (n * 255.0);
            let mg = sg as f64 / (n * 255.0);
            let mb = sb as f64 / (n * 255.0);
            let luma = 0.2126 * mr + 0.7152 * mg + 0.0722 * mb;
            out.push(TileStats {
                tx,
                ty,
                mean_rgb: [mr, mg, mb],
                mean_luma: luma,
                max_ch,
                neon_frac: neon as f64 / n,
            });
        }
    }
    (cols, rows, out)
}

fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut ia, mut ib) = (0usize, 0usize);
    let (ba, bb) = (a.as_bytes(), b.as_bytes());
    while ia < ba.len() && ib < bb.len() {
        if ba[ia].is_ascii_digit() && bb[ib].is_ascii_digit() {
            let sa = ia;
            while ia < ba.len() && ba[ia].is_ascii_digit() {
                ia += 1;
            }
            let sb = ib;
            while ib < bb.len() && bb[ib].is_ascii_digit() {
                ib += 1;
            }
            let na = a[sa..ia].trim_start_matches('0');
            let nb = b[sb..ib].trim_start_matches('0');
            let ord = na.len().cmp(&nb.len()).then_with(|| na.cmp(nb));
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
        } else {
            let ord = ba[ia].cmp(&bb[ib]);
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
            ia += 1;
            ib += 1;
        }
    }
    ba.len().cmp(&bb.len())
}

fn collect_pngs(targets: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for t in targets {
        if t.is_file() {
            out.push(t.clone());
        } else if t.is_dir() {
            let mut entries = std::fs::read_dir(t)
                .with_context(|| format!("read {}", t.display()))?
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|e| e.eq_ignore_ascii_case("png"))
                })
                .collect::<Vec<_>>();
            entries.sort_by(|a, b| natural_cmp(&fname(a), &fname(b)));
            out.extend(entries);
        } else {
            anyhow::bail!("path does not exist: {}", t.display());
        }
    }
    Ok(out)
}

fn fname(p: &Path) -> String {
    p.file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| p.display().to_string())
}

pub fn audit_frames(targets: &[PathBuf], opts: &FrameAuditOptions) -> Result<AuditReport> {
    let files = collect_pngs(targets)?;
    let mut report = AuditReport::default();
    if files.is_empty() {
        anyhow::bail!("no PNG files found in targets");
    }
    let tile = opts.tile_size.max(8);
    let mut loaded: Vec<(PathBuf, RgbImage, u32, u32, Vec<TileStats>)> = Vec::new();
    let mut decode_errors = 0usize;

    for f in &files {
        let bytes = std::fs::read(f).with_context(|| format!("read {}", f.display()))?;
        match decode_png(&bytes) {
            Ok(img) => {
                let (cols, rows, tiles) = compute_tiles(&img, tile);
                loaded.push((f.clone(), img, cols, rows, tiles));
            }
            Err(e) => {
                decode_errors += 1;
                report.notes.push(format!("skipped {}: {e}", fname(f)));
            }
        }
    }

    let mut blank_samples = Vec::new();
    let mut black_outlier_samples = Vec::new();
    let mut neon_samples = Vec::new();
    let mut black_outliers = 0u64;
    let mut neon_tiles = 0u64;

    for (path, img, cols, rows, tiles) in &loaded {
        let (mut min_c, mut max_c) = ([255u8; 3], [0u8; 3]);
        for px in img.rgb.chunks_exact(3) {
            for c in 0..3 {
                min_c[c] = min_c[c].min(px[c]);
                max_c[c] = max_c[c].max(px[c]);
            }
        }
        if min_c == max_c {
            if blank_samples.len() < opts.max_samples {
                blank_samples.push(format!(
                    "{}: uniform RGB({},{},{})",
                    fname(path),
                    min_c[0],
                    min_c[1],
                    min_c[2]
                ));
            }
        } else if (0..3).any(|c| min_c[c] == max_c[c]) {
            if blank_samples.len() < opts.max_samples {
                blank_samples.push(format!(
                    "{}: constant channel(s) min={min_c:?} max={max_c:?}",
                    fname(path)
                ));
            }
        }

        let (cols_u, rows_u) = (*cols as usize, *rows as usize);
        for (idx, t) in tiles.iter().enumerate() {
            if t.neon_frac >= 0.5 {
                neon_tiles += 1;
                if neon_samples.len() < opts.max_samples {
                    neon_samples.push(format!(
                        "{} tile({},{}) {:.0}% magenta/cyan",
                        fname(path),
                        t.tx * tile,
                        t.ty * tile,
                        t.neon_frac * 100.0
                    ));
                }
            }
            if t.mean_luma < 0.015 && t.max_ch < 12 && cols_u >= 3 && rows_u >= 3 {
                let (x, y) = (idx % cols_u, idx / cols_u);
                if x > 0 && x + 1 < cols_u && y > 0 && y + 1 < rows_u {
                    let nb = [
                        tiles[(y - 1) * cols_u + x].mean_luma,
                        tiles[(y + 1) * cols_u + x].mean_luma,
                        tiles[y * cols_u + (x - 1)].mean_luma,
                        tiles[y * cols_u + (x + 1)].mean_luma,
                    ];
                    if nb.iter().all(|&l| l > 0.15) {
                        black_outliers += 1;
                        if black_outlier_samples.len() < opts.max_samples {
                            black_outlier_samples.push(format!(
                                "{} tile({},{}) luma={:.4} neighbors_min={:.3}",
                                fname(path),
                                t.tx * tile,
                                t.ty * tile,
                                t.mean_luma,
                                nb.into_iter().fold(f64::INFINITY, f64::min)
                            ));
                        }
                    }
                }
            }
        }
    }

    if !blank_samples.is_empty() {
        report.findings.push(Finding {
            id: "blank_or_stuck_frame".into(),
            severity: Severity::Error,
            category: "frames",
            title: "Uniform or stuck-channel frame".into(),
            count: blank_samples.len() as u64,
            mitigated: false,
            detail: "Frame is completely solid or has at least one constant color channel".into(),
            samples: blank_samples,
            hint: None,
        });
    }
    if black_outliers > 0 {
        report.findings.push(Finding {
            id: "black_tile_outlier".into(),
            severity: Severity::Warn,
            category: "frames",
            title: "Isolated black tile surrounded by bright neighbors".into(),
            count: black_outliers,
            mitigated: false,
            detail: format!(
                "{tile}x{tile} tile(s) with near-zero luma (<0.015) enclosed by bright (>0.15) neighbors"
            ),
            samples: black_outlier_samples,
            hint: Some("Check for concurrent compute UAV races with `PORT_DIAG_HAZARD_AUDIT=<frame>` or NaN birth with `PORT_DIAG_GPU_NAN=<frame>`.".into()),
        });
    }
    if neon_tiles > 0 {
        report.findings.push(Finding {
            id: "neon_nan_block".into(),
            severity: Severity::Warn,
            category: "frames",
            title: "Saturated magenta/cyan tile".into(),
            count: neon_tiles,
            mitigated: false,
            detail: format!("{tile}x{tile} tile(s) >= 50% pure magenta/cyan (common NaN/uninitialized HDR artifact)"),
            samples: neon_samples,
            hint: None,
        });
    }

    // Temporal flicker across matching-resolution frames.
    let mut flicker_count = 0u64;
    if loaded.len() >= 2 {
        let mut by_dims: BTreeMap<(u32, u32), Vec<usize>> = BTreeMap::new();
        for (i, (_, img, _, _, _)) in loaded.iter().enumerate() {
            by_dims.entry((img.width, img.height)).or_default().push(i);
        }
        let mut flicker_hits: Vec<(f64, String)> = Vec::new();
        for ((w, h), idxs) in by_dims {
            if idxs.len() < 2 {
                continue;
            }
            let ntiles = loaded[idxs[0]].4.len();
            for ti in 0..ntiles {
                let mut min_l = f64::INFINITY;
                let mut max_l = f64::NEG_INFINITY;
                let mut min_f = idxs[0];
                let mut max_f = idxs[0];
                for &fi in &idxs {
                    let l = loaded[fi].4[ti].mean_luma;
                    if l < min_l {
                        min_l = l;
                        min_f = fi;
                    }
                    if l > max_l {
                        max_l = l;
                        max_f = fi;
                    }
                }
                let span = max_l - min_l;
                let rel = if max_l > 1e-6 { span / max_l } else { 0.0 };
                if span >= opts.flicker_thresh && rel >= 0.25 {
                    let t = loaded[idxs[0]].4[ti];
                    flicker_hits.push((
                        span,
                        format!(
                            "{w}x{h} tile({},{}) luma {:.3} ({}) -> {:.3} ({}) delta={:.3}",
                            t.tx * tile,
                            t.ty * tile,
                            min_l,
                            fname(&loaded[min_f].0),
                            max_l,
                            fname(&loaded[max_f].0),
                            span,
                        ),
                    ));
                }
            }
        }
        flicker_hits.sort_by(|a, b| b.0.total_cmp(&a.0));
        flicker_count = flicker_hits.len() as u64;
        if flicker_count > 0 {
            report.findings.push(Finding {
                id: "flickering_tile".into(),
                severity: Severity::Warn,
                category: "frames",
                title: "Temporally flickering tile(s) across captures".into(),
                count: flicker_count,
                mitigated: false,
                detail: format!(
                    "{flicker_count} {tile}x{tile} tile(s) swung by >= {:.3} luma (>=25% relative) across frames (note: intended on moving scenes; use static-camera captures to catch GPU races)",
                    opts.flicker_thresh
                ),
                samples: flicker_hits
                    .into_iter()
                    .take(opts.max_samples)
                    .map(|(_, s)| s)
                    .collect(),
                hint: Some("If captured from a static camera, run with `PORT_DIAG_HAZARD_AUDIT=<frame>` and test `PORT_CS_IMPLICIT_UAV_BARRIER = true`.".into()),
            });
        }
    }

    // Optional A/B diff against reference PNG or directory.
    let mut diff_tiles_total = 0u64;
    if let Some(ref ref_path) = opts.reference {
        let ref_files = collect_pngs(std::slice::from_ref(ref_path))?;
        let mut ref_by_name: BTreeMap<String, PathBuf> = BTreeMap::new();
        for rf in &ref_files {
            ref_by_name.insert(fname(rf), rf.clone());
        }
        let mut diff_hits: Vec<(f64, String)> = Vec::new();
        for (i, (path, img, _, _, tiles)) in loaded.iter().enumerate() {
            let matched = ref_by_name
                .get(&fname(path))
                .or_else(|| ref_files.get(i))
                .or_else(|| (ref_files.len() == 1).then(|| &ref_files[0]));
            let Some(rf) = matched else { continue };
            let rbytes = std::fs::read(rf).with_context(|| format!("read {}", rf.display()))?;
            let rimg = decode_png(&rbytes).with_context(|| format!("decode {}", rf.display()))?;
            if (rimg.width, rimg.height) != (img.width, img.height) {
                report.notes.push(format!(
                    "ref diff skipped for {}: {}x{} != ref {}x{}",
                    fname(path),
                    img.width,
                    img.height,
                    rimg.width,
                    rimg.height
                ));
                continue;
            }
            let (_, _, rtiles) = compute_tiles(&rimg, tile);
            let mut sum_sq = 0f64;
            let mut sum_abs = 0f64;
            for (&a, &b) in img.rgb.iter().zip(rimg.rgb.iter()) {
                let d = (a as f64 - b as f64) / 255.0;
                sum_abs += d.abs();
                sum_sq += d * d;
            }
            let n = img.rgb.len() as f64;
            let mae = sum_abs / n;
            let mse = sum_sq / n;
            let psnr = if mse == 0.0 {
                f64::INFINITY
            } else {
                10.0 * (1.0 / mse).log10()
            };
            report.notes.push(format!(
                "diff {} vs {}: MAE={mae:.4} PSNR={psnr:.2}dB",
                fname(path),
                fname(rf)
            ));
            for (t, rt) in tiles.iter().zip(rtiles.iter()) {
                let dr = (t.mean_rgb[0] - rt.mean_rgb[0]).abs();
                let dg = (t.mean_rgb[1] - rt.mean_rgb[1]).abs();
                let db = (t.mean_rgb[2] - rt.mean_rgb[2]).abs();
                let max_d = dr.max(dg).max(db);
                if max_d >= opts.diff_thresh {
                    diff_hits.push((
                        max_d,
                        format!(
                            "{} tile({},{}) ref=({:.0},{:.0},{:.0}) got=({:.0},{:.0},{:.0}) max_delta={:.3}",
                            fname(path),
                            t.tx * tile,
                            t.ty * tile,
                            rt.mean_rgb[0] * 255.0,
                            rt.mean_rgb[1] * 255.0,
                            rt.mean_rgb[2] * 255.0,
                            t.mean_rgb[0] * 255.0,
                            t.mean_rgb[1] * 255.0,
                            t.mean_rgb[2] * 255.0,
                            max_d,
                        ),
                    ));
                }
            }
        }
        diff_hits.sort_by(|a, b| b.0.total_cmp(&a.0));
        diff_tiles_total = diff_hits.len() as u64;
        if diff_tiles_total > 0 {
            report.findings.push(Finding {
                id: "ab_tile_diff".into(),
                severity: Severity::Warn,
                category: "frames",
                title: "A/B reference tile mismatch".into(),
                count: diff_tiles_total,
                mitigated: false,
                detail: format!(
                    "{diff_tiles_total} {tile}x{tile} tile(s) diverged from reference by >= {:.3} mean channel delta",
                    opts.diff_thresh
                ),
                samples: diff_hits
                    .into_iter()
                    .take(opts.max_samples)
                    .map(|(_, s)| s)
                    .collect(),
                hint: Some("Check `report.json` `pso_failure_samples` to verify no render pipeline silently dropped out.".into()),
            });
        }
    }

    let mut metrics = BTreeMap::new();
    metrics.insert("files".into(), JsonValue::UInt(files.len() as u64));
    metrics.insert("decoded".into(), JsonValue::UInt(loaded.len() as u64));
    metrics.insert(
        "decode_errors".into(),
        JsonValue::UInt(decode_errors as u64),
    );
    metrics.insert("tile_size".into(), JsonValue::UInt(tile as u64));
    metrics.insert("flickering_tiles".into(), JsonValue::UInt(flicker_count));
    metrics.insert(
        "black_tile_outliers".into(),
        JsonValue::UInt(black_outliers),
    );
    metrics.insert("ab_diff_tiles".into(), JsonValue::UInt(diff_tiles_total));

    report.sections.push(SectionSummary {
        name: "frame-audit",
        headline: format!(
            "{}/{} PNG(s) decoded (tile={}px), flicker_tiles={} black_outliers={} neon_tiles={} ab_diff_tiles={}",
            loaded.len(),
            files.len(),
            tile,
            flicker_count,
            black_outliers,
            neon_tiles,
            diff_tiles_total,
        ),
        metrics,
    });
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write as _;

    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    (c >> 1) ^ 0xedb8_8320
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    fn write_chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(ty);
        out.extend_from_slice(data);
        let mut buf = Vec::with_capacity(4 + data.len());
        buf.extend_from_slice(ty);
        buf.extend_from_slice(data);
        out.extend_from_slice(&crc32(&buf).to_be_bytes());
    }

    fn encode_rgb_png(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        write_chunk(&mut out, b"IHDR", &ihdr);
        let mut raw = Vec::with_capacity((w as usize * 3 + 1) * h as usize);
        for y in 0..h as usize {
            raw.push(0);
            raw.extend_from_slice(&rgb[y * w as usize * 3..(y + 1) * w as usize * 3]);
        }
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(&raw).unwrap();
        let idat = enc.finish().unwrap();
        write_chunk(&mut out, b"IDAT", &idat);
        write_chunk(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn detects_flickering_and_isolated_black_tile_and_ab_diff() {
        let dir = crate::bundle_common::TempDirGuard::create_private("port-gpu-frames").unwrap();
        let (w, h) = (48u32, 48u32);
        let mut f0 = vec![180u8; (w * h * 3) as usize];
        // Slight per-channel variation so the frame isn't flagged as solid/stuck.
        f0[0] = 181;
        f0[1] = 179;
        f0[2] = 182;
        let mut f1 = f0.clone();
        // Black out center 16x16 tile (16..32, 16..32) in f1.
        for y in 16..32 {
            for x in 16..32 {
                let o = ((y * w + x) * 3) as usize;
                f1[o..o + 3].copy_from_slice(&[0, 0, 0]);
            }
        }
        let p0 = dir.path().join("f0.png");
        let p1 = dir.path().join("f1.png");
        std::fs::write(&p0, encode_rgb_png(w, h, &f0)).unwrap();
        std::fs::write(&p1, encode_rgb_png(w, h, &f1)).unwrap();

        let rep = audit_frames(
            &[p0.clone(), p1.clone()],
            &FrameAuditOptions {
                reference: Some(p0),
                tile_size: 16,
                flicker_thresh: 0.10,
                diff_thresh: 0.10,
                max_samples: 8,
            },
        )
        .unwrap();
        let has = |id: &str| rep.findings.iter().any(|f| f.id == id);
        assert!(has("flickering_tile"));
        assert!(has("black_tile_outlier"));
        assert!(has("ab_tile_diff"));
    }
}
