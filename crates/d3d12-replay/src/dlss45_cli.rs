//! Offline DLSS 4.5 (rrlite preset M / L) CLI commands for `d3d12-replay`.

use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use d3d12_metal::metal::dlss45::{model, ExposureMode, Precision, Preset, Session};

pub enum Mode {
    Inspect,
    Bench,
    Compare,
}

fn parse_dims(raw: &str, flag: &str) -> Result<(u32, u32)> {
    let (a, b) = raw
        .split_once(['x', 'X'])
        .with_context(|| format!("invalid {flag} {raw:?} (expected WxH, e.g. 1280x720)"))?;
    let w: u32 = a.trim().parse().with_context(|| format!("invalid width in {flag}"))?;
    let h: u32 = b.trim().parse().with_context(|| format!("invalid height in {flag}"))?;
    Ok((w, h))
}

pub fn run<I>(mode: Mode, iter: I) -> Result<()>
where
    I: IntoIterator<Item = String>,
{
    let mut dll: Option<PathBuf> = None;
    let mut preset = Preset::M;
    let mut precision = match mode {
        Mode::Inspect => Precision::Auto,
        Mode::Bench => Precision::Auto,
        Mode::Compare => Precision::Fast,
    };
    let mut render = (1280u32, 720u32);
    let mut out = (2560u32, 1440u32);
    let mut hdr = true;
    let mut exposure_mode = ExposureMode::Auto;
    let mut warmup: usize = 3;
    let mut iters: usize = 10;
    let mut frames: usize = 3;

    let mut it = iter.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--dll" => dll = Some(PathBuf::from(it.next().context("--dll needs a value")?)),
            "--preset" => {
                let raw = it.next().context("--preset needs a value")?;
                preset = Preset::parse(&raw)
                    .with_context(|| format!("invalid --preset {raw:?} (expected M or L)"))?;
            }
            "--precision" => {
                let raw = it.next().context("--precision needs a value")?;
                precision = Precision::parse(&raw).with_context(|| {
                    format!("invalid --precision {raw:?} (expected auto, fast, half, or exact)")
                })?;
            }
            "--render" => render = parse_dims(&it.next().context("--render needs WxH")?, "--render")?,
            "--out" => out = parse_dims(&it.next().context("--out needs WxH")?, "--out")?,
            "--ldr" => hdr = false,
            "--hdr" => hdr = true,
            "--exposure" => {
                let raw = it.next().context("--exposure needs a value")?;
                exposure_mode = ExposureMode::parse(&raw).with_context(|| {
                    format!("invalid --exposure {raw:?} (expected auto, internal, or game)")
                })?;
            }
            "--warmup" => warmup = it.next().context("--warmup needs N")?.parse()?,
            "--iters" => iters = it.next().context("--iters needs N")?.parse()?,
            "--frames" => frames = it.next().context("--frames needs N")?.parse()?,
            other => bail!("unknown DLSS 4.5 option: {other}"),
        }
    }

    let dll_path = dll
        .or_else(|| std::env::var_os("PORT_DLSS45_DLL").filter(|v| !v.is_empty()).map(PathBuf::from))
        .context("--dll <path/to/nvngx_dlss.dll> (or PORT_DLSS45_DLL) is required")?;

    match mode {
        Mode::Inspect => {
            let info = model::inspect_dll(&dll_path).map_err(anyhow::Error::msg)?;
            println!("dlss45 inspect: {}", dll_path.display());
            println!(
                "  size={} bytes sha256={} (known_310_9_16={})",
                info.file_bytes, info.sha256, info.is_known_310_9_16
            );
            println!(
                "  init_fn_rva={:#x} dither_rva={:#x} dither_sha256={}",
                info.init_fn_rva, info.dither_rva, info.dither_sha256
            );
            println!(
                "  preset M: w8={} B ({}) w16={} B ({}) change=({:.6}, {:.6}) sigma={:.4} rho={:.6} gain={:.6}",
                info.m_w8_bytes,
                &info.m_w8_sha256[..16],
                info.m_w16_bytes,
                &info.m_w16_sha256[..16],
                info.m_constants.change_scale,
                info.m_constants.change_gain,
                info.m_constants.dec0_sigma,
                info.m_constants.dec0_rho,
                info.m_constants.post_gain,
            );
            println!(
                "  preset L: w8={} B ({}) w16={} B ({}) change=({:.6}, {:.6}) sigma={:.4} rho={:.6} gain={:.6}",
                info.l_w8_bytes,
                &info.l_w8_sha256[..16],
                info.l_w16_bytes,
                &info.l_w16_sha256[..16],
                info.l_constants.change_scale,
                info.l_constants.change_gain,
                info.l_constants.dec0_sigma,
                info.l_constants.dec0_rho,
                info.l_constants.post_gain,
            );
            Ok(())
        }
        Mode::Bench => {
            let mut sess = Session::open(&dll_path).map_err(anyhow::Error::msg)?;
            sess.engine.exposure_mode = exposure_mode;
            let r = sess
                .bench(preset, precision, render.0, render.1, out.0, out.1, hdr, warmup, iters)
                .map_err(anyhow::Error::msg)?;
            println!(
                "dlss45 bench: preset={} precision={} {} {}x{} -> {}x{}",
                r.preset.as_str(),
                r.precision.as_str(),
                if r.hdr { "HDR" } else { "LDR" },
                r.render_w,
                r.render_h,
                r.out_w,
                r.out_h,
            );
            println!(
                "  memory: weights={:.2} MiB scratch={:.1} MiB",
                r.weight_bytes as f64 / (1024.0 * 1024.0),
                r.scratch_bytes as f64 / (1024.0 * 1024.0),
            );
            println!(
                "  timing ({iters} iters, {warmup} warmup): min={:.3} ms median={:.3} ms mean={:.3} ms",
                r.min_ms, r.median_ms, r.mean_ms
            );
            Ok(())
        }
        Mode::Compare => {
            let mut sess = Session::open(&dll_path).map_err(anyhow::Error::msg)?;
            sess.engine.exposure_mode = exposure_mode;
            let (eff, reports) = sess
                .compare_precision(preset, precision, render.0, render.1, out.0, out.1, hdr, frames)
                .map_err(anyhow::Error::msg)?;
            println!(
                "dlss45 compare: preset={} {} vs exact ({}) {}x{} -> {}x{}",
                preset.as_str(),
                eff.as_str(),
                if hdr { "HDR" } else { "LDR" },
                render.0,
                render.1,
                out.0,
                out.1,
            );
            for r in reports {
                println!(
                    "  frame {}: PSNR={:.2} dB rmse={:.6} max_abs={:.6} non_finite={}",
                    r.frame, r.psnr_db, r.rmse, r.max_abs_diff, r.non_finite
                );
            }
            Ok(())
        }
    }
}
