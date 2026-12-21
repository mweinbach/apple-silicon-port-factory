//! Offline OpenDLSS-NR (DLSS 5 Neural Rendering) CLI commands for `d3d12-replay`.

use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use d3d12_metal::metal::nr::geometry::Geometry;
use d3d12_metal::metal::nr::parity::{bytes_to_f32_vec, plan_fixture};
use d3d12_metal::metal::nr::{NrPrecision, Session};

pub enum Mode {
    Bench,
    Parity,
    Compare,
}

pub fn run<I>(mode: Mode, iter: I) -> Result<()>
where
    I: IntoIterator<Item = String>,
{
    let mut model: Option<PathBuf> = None;
    let mut fixture: Option<PathBuf> = None;
    let mut width: u32 = 1280;
    let mut height: u32 = 720;
    let mut precision = match mode {
        Mode::Parity => NrPrecision::Exact,
        Mode::Bench | Mode::Compare => NrPrecision::Fast,
    };
    let mut warmup: usize = 3;
    let mut iters: usize = 10;
    let mut repeat: usize = 2;
    let mut verify_hashes = true;

    let mut it = iter.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--model" => model = Some(PathBuf::from(it.next().context("--model needs a value")?)),
            "--fixture" => {
                fixture = Some(PathBuf::from(it.next().context("--fixture needs a value")?))
            }
            "--width" => {
                width = it
                    .next()
                    .context("--width needs a value")?
                    .parse()
                    .context("invalid --width")?
            }
            "--height" => {
                height = it
                    .next()
                    .context("--height needs a value")?
                    .parse()
                    .context("invalid --height")?
            }
            "--precision" => {
                let raw = it.next().context("--precision needs a value")?;
                precision = match raw.trim().to_ascii_lowercase().as_str() {
                    "fast" => NrPrecision::Fast,
                    "int8" | "i8" => NrPrecision::Int8,
                    "mxint8" | "mxi8" => NrPrecision::MxInt8,
                    "exact" => NrPrecision::Exact,
                    _ => bail!("invalid --precision {raw:?} (expected fast, int8, mxint8, or exact)"),
                };
            }
            "--warmup" => {
                warmup = it
                    .next()
                    .context("--warmup needs a value")?
                    .parse()
                    .context("invalid --warmup")?
            }
            "--iters" => {
                iters = it
                    .next()
                    .context("--iters needs a value")?
                    .parse()
                    .context("invalid --iters")?
            }
            "--repeat" => {
                repeat = it
                    .next()
                    .context("--repeat needs a value")?
                    .parse()
                    .context("invalid --repeat")?
            }
            "--no-verify" => verify_hashes = false,
            other => bail!("unknown OpenDLSS-NR option: {other}"),
        }
    }

    let model_dir = model.context("--model <dir> is required")?;
    let mut sess = Session::open(&model_dir, verify_hashes).map_err(anyhow::Error::msg)?;

    match mode {
        Mode::Bench => {
            let r = sess
                .bench(width, height, precision, warmup, iters)
                .map_err(anyhow::Error::msg)?;
            println!(
                "opendlss-nr bench: {}-block precision={} valid={}x{} padded={}x{} dispatches={}",
                r.block_count,
                r.precision.as_str(),
                r.geometry.valid_width,
                r.geometry.valid_height,
                r.geometry.full_width,
                r.geometry.full_height,
                r.dispatches,
            );
            println!(
                "  memory: weights={:.1} MiB pool={:.1} MiB peak_live={:.1} MiB",
                r.weight_bytes as f64 / (1024.0 * 1024.0),
                r.pool_bytes as f64 / (1024.0 * 1024.0),
                r.peak_live_bytes as f64 / (1024.0 * 1024.0),
            );
            println!(
                "  timing ({iters} iters, {warmup} warmup): min={:.3} ms median={:.3} ms mean={:.3} ms",
                r.min_ms, r.median_ms, r.mean_ms
            );
            Ok(())
        }
        Mode::Parity => {
            let fix_dir = fixture.context("--nr-parity requires --fixture <dir>")?;
            let r = sess
                .verify_fixture(&fix_dir, precision, repeat)
                .map_err(anyhow::Error::msg)?;
            println!(
                "opendlss-nr parity: {}-block precision={} valid={}x{} padded={}x{} dispatches={} min={:.3} ms",
                r.block_count,
                precision.as_str(),
                r.geometry.valid_width,
                r.geometry.valid_height,
                r.geometry.full_width,
                r.geometry.full_height,
                r.dispatches,
                r.min_ms,
            );
            println!(
                "  repeatable={} instrumented_matches={} nan_weights_replaced={} bit_exact={} tolerated={} failures={}",
                r.repeatable,
                r.instrumented_matches_production,
                r.nan_weights_replaced,
                r.bit_exact,
                r.tolerated,
                r.failures,
            );
            for line in &r.lines {
                println!("  {line}");
            }
            if r.failures > 0 {
                bail!("OpenDLSS-NR parity failed with {} failure(s)", r.failures);
            }
            Ok(())
        }
        Mode::Compare => {
            let (geom, features) = if let Some(fix_dir) = fixture {
                let plan = plan_fixture(&fix_dir, sess.model.topology.block_count)
                    .map_err(anyhow::Error::msg)?;
                let g = Geometry::from_valid(plan.valid_width, plan.valid_height)
                    .map_err(anyhow::Error::msg)?;
                let feat = if let Some((ref pp, pw, ph, ref cond)) = plan.proxy {
                    let raw = std::fs::read(pp).with_context(|| format!("read {}", pp.display()))?;
                    sess.preprocess_proxy(&g, &bytes_to_f32_vec(&raw), pw, ph, cond)
                        .map_err(anyhow::Error::msg)?
                } else {
                    let fp = plan.features.as_ref().unwrap();
                    let raw = std::fs::read(fp).with_context(|| format!("read {}", fp.display()))?;
                    bytes_to_f32_vec(&raw)
                };
                (g, feat)
            } else {
                let g = Geometry::from_valid(width, height).map_err(anyhow::Error::msg)?;
                let feat = vec![0.0625f32; (g.full_rows() as usize) * 16];
                (g, feat)
            };
            let c = sess
                .compare_vs_exact(&geom, &features, precision)
                .map_err(anyhow::Error::msg)?;
            println!(
                "opendlss-nr compare: {}-block candidate={} vs exact valid={}x{} padded={}x{}",
                sess.model.topology.block_count,
                precision.as_str(),
                geom.valid_width,
                geom.valid_height,
                geom.full_width,
                geom.full_height,
            );
            println!(
                "  timing: fast={:.3} ms exact={:.3} ms speedup={:.2}x",
                c.fast_ms,
                c.exact_ms,
                if c.fast_ms > 0.0 { c.exact_ms / c.fast_ms } else { 0.0 },
            );
            println!(
                "  head ({} values): exact_bits={} signed_zeros={} non_finite=(fast:{}, exact:{}) max_abs={:.6} mean_abs={:.6} rmse={:.6} psnr={:.2} dB",
                c.count,
                c.exact_bits,
                c.signed_zeros,
                c.non_finite_fast,
                c.non_finite_exact,
                c.max_abs,
                c.mean_abs,
                c.rmse,
                c.psnr_db,
            );
            Ok(())
        }
    }
}
