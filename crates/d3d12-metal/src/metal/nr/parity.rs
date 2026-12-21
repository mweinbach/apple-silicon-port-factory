//! OpenDLSS-NR fixture manifest validation, bit-exact parity comparisons, and
//! fast-vs-exact statistical metrics (PSNR / RMSE / max-abs).
//!
//! Matches the strict fixture contract of `maanHimself/OpenDLSS-NR`
//! (`MIT License`, `src/main.cpp`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::geometry::{Geometry, Topology};
use super::numeric::{composed_no_history, e4m3_to_f32, JsonValue};

#[derive(Clone, Debug)]
pub struct BoundaryRef {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub channels: u32,
    pub path: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Conditioning {
    pub local_tone: f32,
    pub local_structure: f32,
    pub skin_structure: f32,
    pub style: f32,
    pub auto_mask: bool,
    pub seed: u32,
}

#[derive(Clone, Debug)]
pub struct FixturePlan {
    pub valid_width: u32,
    pub valid_height: u32,
    pub full_width: u32,
    pub full_height: u32,
    pub proxy: Option<(PathBuf, u32, u32, Conditioning)>,
    pub features: Option<PathBuf>,
    pub check_boundaries: bool,
    pub check_head: bool,
    pub check_output: bool,
    pub boundaries: Vec<BoundaryRef>,
    pub omitted: Vec<(String, String)>,
    pub head_file: Option<PathBuf>,
    pub output_file: Option<PathBuf>,
    pub output_is_u8: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    BitExact,
    SignedZeroOnly,
    WithinTolerance,
    Mismatch,
}

#[derive(Clone, Debug, Default)]
pub struct Tally {
    pub count: usize,
    pub differing: usize,
    pub signed_zeros: usize,
    pub tolerated: usize,
    pub first: Option<usize>,
    pub max_abs: f64,
    pub sum_squares: f64,
}

impl Tally {
    fn miss(&mut self, index: usize, diff: f64) {
        if self.first.is_none() {
            self.first = Some(index);
        }
        self.differing += 1;
        let a = diff.abs();
        if a.is_finite() && a > self.max_abs {
            self.max_abs = a;
        }
        if diff.is_finite() {
            self.sum_squares += diff * diff;
        }
    }

    pub fn verdict(&self) -> Verdict {
        if self.differing > 0 {
            Verdict::Mismatch
        } else if self.signed_zeros > 0 {
            Verdict::SignedZeroOnly
        } else if self.tolerated > 0 {
            Verdict::WithinTolerance
        } else {
            Verdict::BitExact
        }
    }

    pub fn rmse(&self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            (self.sum_squares / self.count as f64).sqrt()
        }
    }

    pub fn describe(&self) -> String {
        match self.verdict() {
            Verdict::BitExact => format!("bit-exact ({}/{})", self.count, self.count),
            Verdict::SignedZeroOnly => {
                format!("FAIL signed-zero-only ({} of {})", self.signed_zeros, self.count)
            }
            Verdict::WithinTolerance => format!(
                "within tolerance ({} exact, {} +/-1 of {})",
                self.count - self.tolerated,
                self.tolerated,
                self.count
            ),
            Verdict::Mismatch => format!(
                "MISMATCH ({} differing, {} signed-zero, max_abs={:.6}, rmse={:.6})",
                self.differing,
                self.signed_zeros,
                self.max_abs,
                self.rmse()
            ),
        }
    }
}

/// Summary of running [`super::Session::verify_fixture`].
#[derive(Clone, Debug)]
pub struct ParityReport {
    pub block_count: u32,
    pub geometry: Geometry,
    pub dispatches: u32,
    pub min_ms: f64,
    pub repeatable: bool,
    pub instrumented_matches_production: bool,
    pub nan_weights_replaced: usize,
    pub bit_exact: usize,
    pub tolerated: usize,
    pub failures: usize,
    pub lines: Vec<String>,
}

/// Comparison stats between `fast` (Metal 4.1 MPP) and `exact` (Ada F13/F24) runs.
#[derive(Clone, Debug)]
pub struct CompareReport {
    pub count: usize,
    pub exact_bits: usize,
    pub signed_zeros: usize,
    pub non_finite_fast: usize,
    pub non_finite_exact: usize,
    pub max_abs: f64,
    pub mean_abs: f64,
    pub rmse: f64,
    pub psnr_db: f64,
    pub fast_ms: f64,
    pub exact_ms: f64,
}

fn check_file_size(path: &Path, expected: u64) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if meta.len() != expected {
        return Err(format!(
            "{} holds {} bytes, its shape needs {expected}",
            path.display(),
            meta.len()
        ));
    }
    Ok(())
}

pub fn plan_fixture(fixture_dir: &Path, block_count: u32) -> Result<FixturePlan, String> {
    let tp = Topology::for_block_count(block_count)?;
    let manifest_path = fixture_dir.join("manifest.json");
    let text = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("cannot read {}: {e}", manifest_path.display()))?;
    let m = JsonValue::parse(&text)
        .map_err(|e| format!("invalid {}: {e}", manifest_path.display()))?;

    let mut problems = Vec::<String>::new();
    let mut read_dims = |key: &str| -> (u32, u32) {
        match m.get(key).and_then(JsonValue::as_array) {
            Some(arr) if arr.len() == 2 => (
                arr[0].as_u64().unwrap_or(0) as u32,
                arr[1].as_u64().unwrap_or(0) as u32,
            ),
            _ => {
                problems.push(format!("\"{key}\" must be [width, height]"));
                (0, 0)
            }
        }
    };
    let (valid_width, valid_height) = read_dims("sourceDimensions");
    let (full_width, full_height) = read_dims("fullDimensions");
    let full_rows = (full_width as u64) * (full_height as u64);

    let has_proxy = m.get("proxy").is_some();
    let has_feat = m.get("inputFeatures").is_some();
    if has_proxy == has_feat {
        problems.push("exactly one of \"proxy\" and \"inputFeatures\" is required".into());
    }
    let mut proxy = None;
    let mut features = None;
    if let Some(p) = m.get("proxy") {
        let pw = p.get("width").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
        let ph = p.get("height").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
        if pw == 0 || ph == 0 {
            problems.push("proxy width/height must be positive".into());
        }
        let file = p.get("file").and_then(JsonValue::as_str).unwrap_or("");
        let path = fixture_dir.join(file);
        if file.is_empty() {
            problems.push("proxy missing \"file\"".into());
        } else if let Err(e) = check_file_size(&path, (pw as u64) * (ph as u64) * 16) {
            problems.push(format!("proxy: {e}"));
        }
        let cond_v = m.get("conditioning");
        let seed_v = m.get("seed").and_then(JsonValue::as_u64);
        let auto_v = m.get("autoMask").and_then(JsonValue::as_bool);
        if cond_v.is_none() || seed_v.is_none() || auto_v.is_none() {
            problems.push("proxy fixture requires \"conditioning\", \"seed\", and \"autoMask\"".into());
        } else {
            let c = cond_v.unwrap();
            proxy = Some((
                path,
                pw,
                ph,
                Conditioning {
                    local_tone: c.get("localTone").and_then(JsonValue::as_f64).unwrap_or(1.0) as f32,
                    local_structure: c.get("localStructure").and_then(JsonValue::as_f64).unwrap_or(1.0) as f32,
                    skin_structure: c.get("skinStructure").and_then(JsonValue::as_f64).unwrap_or(-1.0) as f32,
                    style: c.get("style").and_then(JsonValue::as_f64).unwrap_or(0.0) as f32,
                    auto_mask: auto_v.unwrap(),
                    seed: seed_v.unwrap() as u32,
                },
            ));
        }
    } else if let Some(f) = m.get("inputFeatures") {
        let file = f.get("file").and_then(JsonValue::as_str).unwrap_or("");
        let path = fixture_dir.join(file);
        if file.is_empty() {
            problems.push("inputFeatures missing \"file\"".into());
        } else if let Err(e) = check_file_size(&path, full_rows * 16 * 4) {
            problems.push(format!("inputFeatures: {e}"));
        } else {
            features = Some(path);
        }
    }

    let mut checks = BTreeSet::<String>::new();
    match m.get("checks").and_then(JsonValue::as_array) {
        Some(arr) if !arr.is_empty() => {
            for c in arr {
                let s = c.as_str().unwrap_or("");
                if !matches!(s, "boundaries" | "head" | "output") {
                    problems.push(format!("unknown check {s:?}"));
                } else if !checks.insert(s.to_string()) {
                    problems.push(format!("check {s:?} listed twice"));
                }
            }
        }
        _ => problems.push("\"checks\" must be a non-empty array of boundaries/head/output".into()),
    }
    let check_boundaries = checks.contains("boundaries");
    let check_head = checks.contains("head");
    let check_output = checks.contains("output");

    let has_boundary_keys = m.get("blocks").and_then(JsonValue::as_array).is_some_and(|a| !a.is_empty())
        || m.get("transitions").and_then(JsonValue::as_array).is_some_and(|a| !a.is_empty())
        || m.get("omittedBoundaries").is_some();
    let mut boundaries = Vec::new();
    let mut omitted = Vec::new();
    if check_boundaries {
        let mut by_name = BTreeMap::<String, BoundaryRef>::new();
        let add = |name: String, entry: &JsonValue, by_name: &mut BTreeMap<String, BoundaryRef>, problems: &mut Vec<String>| {
            let w = entry.get("width").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
            let h = entry.get("height").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
            let c = entry.get("channels").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
            let file = entry.get("file").and_then(JsonValue::as_str).unwrap_or("");
            let path = fixture_dir.join(file);
            if w == 0 || h == 0 || c == 0 {
                problems.push(format!("{name}: width/height/channels must be positive"));
            }
            if file.is_empty() {
                problems.push(format!("{name}: missing \"file\""));
            } else if let Err(e) = check_file_size(&path, (w as u64) * (h as u64) * (c as u64)) {
                problems.push(format!("{name}: {e}"));
            }
            if by_name.insert(name.clone(), BoundaryRef { name: name.clone(), width: w, height: h, channels: c, path }).is_some() {
                problems.push(format!("{name} listed twice"));
            }
        };
        if let Some(arr) = m.get("blocks").and_then(JsonValue::as_array) {
            for e in arr {
                match e.get("block").and_then(JsonValue::as_u64) {
                    Some(b) => add(format!("block-{b}"), e, &mut by_name, &mut problems),
                    None => problems.push("a \"blocks\" entry has no \"block\"".into()),
                }
            }
        }
        if let Some(arr) = m.get("transitions").and_then(JsonValue::as_array) {
            for e in arr {
                match e.get("id").and_then(JsonValue::as_str) {
                    Some(id) => add(format!("transition-{id}"), e, &mut by_name, &mut problems),
                    None => problems.push("a \"transitions\" entry has no \"id\"".into()),
                }
            }
        }
        let mut omitted_map = BTreeMap::<String, String>::new();
        if let Some(obj) = m.get("omittedBoundaries").and_then(JsonValue::as_object) {
            for (k, v) in obj {
                let reason = v.as_str().unwrap_or("");
                if reason.is_empty() {
                    problems.push(format!("omitted boundary {k} gives no reason"));
                }
                omitted_map.insert(k.clone(), reason.to_string());
            }
        }
        let names = tp.reference_boundary_names();
        for name in by_name.keys() {
            if !names.contains(name) {
                problems.push(format!("{name} is not a boundary of this {block_count}-block graph"));
            }
        }
        for name in omitted_map.keys() {
            if !names.contains(name) {
                problems.push(format!("omitted {name} is not a boundary of this {block_count}-block graph"));
            }
            if by_name.contains_key(name) {
                problems.push(format!("{name} is both compared and omitted"));
            }
        }
        let mut unaccounted = Vec::new();
        for name in &names {
            if let Some(r) = by_name.remove(name) {
                boundaries.push(r);
            } else if let Some(reason) = omitted_map.remove(name) {
                omitted.push((name.clone(), reason));
            } else {
                unaccounted.push(name.as_str());
            }
        }
        if !unaccounted.is_empty() {
            let preview = unaccounted.iter().take(8).copied().collect::<Vec<_>>().join(", ");
            problems.push(format!(
                "{} of {} boundaries unaccounted for ({preview})",
                unaccounted.len(),
                names.len()
            ));
        }
    } else if has_boundary_keys {
        problems.push("fixture carries boundary references without declaring \"boundaries\" check".into());
    }

    let mut head_file = None;
    if check_head != m.get("referenceHead").is_some() {
        problems.push(if check_head {
            "\"head\" check requires \"referenceHead\"".into()
        } else {
            "\"referenceHead\" present without \"head\" check".into()
        });
    } else if let Some(h) = m.get("referenceHead") {
        let file = h.get("file").and_then(JsonValue::as_str).unwrap_or("");
        let path = fixture_dir.join(file);
        if file.is_empty() {
            problems.push("referenceHead missing \"file\"".into());
        } else if let Err(e) = check_file_size(&path, full_rows * 16) {
            problems.push(format!("referenceHead: {e}"));
        } else {
            head_file = Some(path);
        }
    }

    let mut output_file = None;
    let mut output_is_u8 = false;
    if check_output != m.get("nativeOutput").is_some() {
        problems.push(if check_output {
            "\"output\" check requires \"nativeOutput\"".into()
        } else {
            "\"nativeOutput\" present without \"output\" check".into()
        });
    } else if let Some(o) = m.get("nativeOutput") {
        let dtype = o.get("dtype").and_then(JsonValue::as_str).unwrap_or("");
        let w = o.get("width").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
        let h = o.get("height").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
        let file = o.get("file").and_then(JsonValue::as_str).unwrap_or("");
        let path = fixture_dir.join(file);
        if w != valid_width || h != valid_height {
            problems.push("nativeOutput dimensions do not match sourceDimensions".into());
        }
        match dtype {
            "f32" => {
                if !has_proxy {
                    problems.push("f32 nativeOutput requires a proxy input".into());
                }
                if let Err(e) = check_file_size(&path, (w as u64) * (h as u64) * 16) {
                    problems.push(format!("nativeOutput: {e}"));
                } else {
                    output_file = Some(path);
                }
            }
            "u8" => {
                output_is_u8 = true;
                if let Err(e) = check_file_size(&path, (w as u64) * (h as u64) * 4) {
                    problems.push(format!("nativeOutput: {e}"));
                } else {
                    output_file = Some(path);
                }
            }
            _ => problems.push("nativeOutput \"dtype\" must be \"f32\" or \"u8\"".into()),
        }
    }

    if !problems.is_empty() {
        return Err(format!(
            "fixture rejected ({} problems):\n  - {}",
            problems.len(),
            problems.join("\n  - ")
        ));
    }
    Ok(FixturePlan {
        valid_width,
        valid_height,
        full_width,
        full_height,
        proxy,
        features,
        check_boundaries,
        check_head,
        check_output,
        boundaries,
        omitted,
        head_file,
        output_file,
        output_is_u8,
    })
}

pub fn compare_e4(actual: &[u8], expected: &[u8]) -> Tally {
    let mut t = Tally { count: expected.len(), ..Default::default() };
    for (i, (&a, &e)) in actual.iter().zip(expected.iter()).enumerate() {
        if a == e {
            continue;
        }
        if (a & 0x7f) == 0 && (e & 0x7f) == 0 {
            t.signed_zeros += 1;
            continue;
        }
        t.miss(i, f64::from(e4m3_to_f32(a)) - f64::from(e4m3_to_f32(e)));
    }
    t
}

pub fn compare_f32_bits(actual: &[f32], expected: &[f32]) -> Tally {
    let mut t = Tally { count: expected.len(), ..Default::default() };
    for (i, (&af, &ef)) in actual.iter().zip(expected.iter()).enumerate() {
        let a = af.to_bits();
        let e = ef.to_bits();
        if a == e {
            continue;
        }
        if ((a | e) & 0x7fff_ffff) == 0 {
            t.signed_zeros += 1;
            continue;
        }
        t.miss(i, f64::from(af) - f64::from(ef));
    }
    t
}

pub fn compare_output(plan: &FixturePlan, head: &[f32], input_f32: &[f32], expected: &[u8]) -> Tally {
    let mut t = Tally {
        count: (plan.valid_width as usize) * (plan.valid_height as usize) * 3,
        ..Default::default()
    };
    let mut idx = 0usize;
    for y in 0..plan.valid_height as usize {
        for x in 0..plan.valid_width as usize {
            for c in 0..3usize {
                let h = head[(y * plan.full_width as usize + x) * 4 + c];
                let pixel = y * plan.valid_width as usize + x;
                if plan.output_is_u8 {
                    let centred = input_f32[(y * plan.full_width as usize + x) * 16 + 4 + c];
                    let pub_u8 = (composed_no_history(h, centred) * 255.0 + 0.5)
                        .floor()
                        .clamp(0.0, 255.0) as i32;
                    let exp_u8 = expected[pixel * 4 + c] as i32;
                    if pub_u8 == exp_u8 {
                        // exact
                    } else if (pub_u8 - exp_u8).abs() == 1 {
                        t.tolerated += 1;
                    } else {
                        t.miss(idx, f64::from(pub_u8 - exp_u8));
                    }
                } else {
                    let centred = input_f32[pixel * 4 + c].mul_add(0.125, -0.0625);
                    let pub_f = composed_no_history(h, centred);
                    let off = (pixel * 4 + c) * 4;
                    let exp_bits = u32::from_le_bytes(expected[off..off + 4].try_into().unwrap());
                    let pub_bits = pub_f.to_bits();
                    if pub_bits == exp_bits {
                        // exact
                    } else if ((pub_bits | exp_bits) & 0x7fff_ffff) == 0 {
                        t.signed_zeros += 1;
                    } else {
                        t.miss(idx, f64::from(pub_f) - f64::from(f32::from_bits(exp_bits)));
                    }
                }
                idx += 1;
            }
        }
    }
    t
}

pub fn summarize_head_diff(fast: &[f32], exact: &[f32], fast_ms: f64, exact_ms: f64) -> CompareReport {
    let count = fast.len().min(exact.len());
    let mut exact_bits = 0usize;
    let mut signed_zeros = 0usize;
    let mut non_finite_fast = 0usize;
    let mut non_finite_exact = 0usize;
    let mut max_abs = 0.0f64;
    let mut sum_abs = 0.0f64;
    let mut sum_sq = 0.0f64;
    let mut peak = 1.0f64;
    let mut finite_pairs = 0usize;
    for i in 0..count {
        let a = fast[i];
        let b = exact[i];
        if !a.is_finite() {
            non_finite_fast += 1;
        }
        if !b.is_finite() {
            non_finite_exact += 1;
        }
        let ab = a.to_bits();
        let bb = b.to_bits();
        if ab == bb {
            exact_bits += 1;
        } else if ((ab | bb) & 0x7fff_ffff) == 0 {
            signed_zeros += 1;
        }
        if a.is_finite() && b.is_finite() {
            let d = (f64::from(a) - f64::from(b)).abs();
            max_abs = max_abs.max(d);
            sum_abs += d;
            sum_sq += d * d;
            peak = peak.max(f64::from(b).abs());
            finite_pairs += 1;
        }
    }
    let rmse = if finite_pairs > 0 { (sum_sq / finite_pairs as f64).sqrt() } else { f64::NAN };
    let mean_abs = if finite_pairs > 0 { sum_abs / finite_pairs as f64 } else { f64::NAN };
    let psnr_db = if rmse == 0.0 {
        f64::INFINITY
    } else if rmse.is_finite() {
        20.0 * (peak / rmse).log10()
    } else {
        f64::NAN
    };
    CompareReport {
        count,
        exact_bits,
        signed_zeros,
        non_finite_fast,
        non_finite_exact,
        max_abs,
        mean_abs,
        rmse,
        psnr_db,
        fast_ms,
        exact_ms,
    }
}

pub fn bytes_to_f32_vec(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}
