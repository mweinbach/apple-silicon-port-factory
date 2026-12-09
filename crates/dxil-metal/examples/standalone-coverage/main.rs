//! Audit original standalone Direct3D requests. No renderer or PSO is involved.
mod audit;
mod device;
mod report;
#[cfg(test)]
mod tests;

use dxil_metal::{
    manifest::Manifest, native::native_target, BackendKind, CacheConfig, CompilerPolicy,
    ShaderPipeline,
};
use report::{Baseline, Phase};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

const USAGE: &str = "\
standalone-coverage [--json] [--expect-sha256 HEX] [--jobs N]
    [--metallib NEW_CACHE [--msl-cache-mib N] | --cache-only CACHE --against BUILD.json] [--load] MANIFEST

Read the directory containing records.aw2m or the file itself. Translate each
original DXIL or SM4/5 request. --metallib additionally builds and checks exact
native libraries. --msl-cache-mib N shares identical generated MSL within a
strict build (1 to 1024 MiB, off by default). --load asks the local Metal device to open each library and
check the exported function. --cache-only verifies every disk lookup against a prior build
report without translating or discovering tools. Use PORT_SHADER_FINGERPRINT
when several native namespaces exist. --jobs accepts 1 to 64 workers and defaults to 1.
No PSO or draw.
Any loss, including unsupported inputs and an empty inventory, fails the run.";

struct Options {
    dir: PathBuf,
    phase: Phase,
    cache: Option<PathBuf>,
    against: Option<PathBuf>,
    expected: Option<String>,
    jobs: usize,
    msl_cache_mib: Option<u32>,
    json: bool,
    load: bool,
}

impl Options {
    fn parse(args: Vec<OsString>) -> Result<Self, String> {
        let mut it = args.into_iter();
        let (mut dir, mut cache, mut against, mut expected, mut jobs) =
            (None, None, None, None, None);
        let mut phase = Phase::Translate;
        let mut msl_cache_mib = None;
        let mut json = false;
        let mut load = false;
        while let Some(arg) = it.next() {
            let mut value = || {
                it.next()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("missing value for {arg:?}"))
            };
            match arg.to_str() {
                Some("--json") => json = true,
                Some("--load") => load = true,
                Some("--msl-cache-mib") if msl_cache_mib.is_none() => {
                    msl_cache_mib = Some(
                        value()?
                            .to_str()
                            .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                            .and_then(|s| s.parse::<u32>().ok())
                            .filter(|n| (1..=1024).contains(n))
                            .ok_or("--msl-cache-mib needs an integer from 1 to 1024")?,
                    );
                }
                Some("--jobs") if jobs.is_none() => {
                    jobs = Some(
                        value()?
                            .to_str()
                            .and_then(|s| s.parse::<usize>().ok())
                            .filter(|n| (1..=64).contains(n))
                            .ok_or("--jobs needs an integer from 1 to 64")?,
                    );
                }
                Some("--expect-sha256") if expected.is_none() => {
                    let s = value()?.into_string().map_err(|_| "invalid digest")?;
                    if s.len() != 64 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
                        return Err("--expect-sha256 needs 64 hexadecimal digits".into());
                    }
                    expected = Some(s.to_ascii_lowercase());
                }
                Some("--metallib" | "--cache-only") if cache.is_none() => {
                    phase = if arg == "--metallib" {
                        Phase::Metallib
                    } else {
                        Phase::CacheOnly
                    };
                    cache = Some(PathBuf::from(value()?));
                }
                Some("--against") if against.is_none() => against = Some(PathBuf::from(value()?)),
                _ if dir.is_none() && !arg.to_string_lossy().starts_with('-') => {
                    dir = Some(PathBuf::from(arg))
                }
                _ => return Err(format!("unexpected argument {arg:?}\n{USAGE}")),
            }
        }
        if against.is_some() != (phase == Phase::CacheOnly) {
            return Err("--cache-only and --against must be used together".into());
        }
        if msl_cache_mib.is_some() && phase != Phase::Metallib {
            return Err("--msl-cache-mib requires --metallib".into());
        }
        if load && phase == Phase::Translate {
            return Err("--load requires --metallib or --cache-only".into());
        }
        let mut dir = dir.ok_or(USAGE)?;
        if dir.file_name().is_some_and(|s| s == "records.aw2m") && !dir.is_dir() {
            dir.pop();
            if dir.as_os_str().is_empty() {
                dir.push(".");
            }
        }
        Ok(Self {
            dir,
            phase,
            cache,
            against,
            expected,
            jobs: jobs.unwrap_or(1),
            msl_cache_mib,
            json,
            load,
        })
    }

    fn pipeline(&self) -> Result<Option<ShaderPipeline>, String> {
        let Some(root) = &self.cache else {
            return Ok(None);
        };
        if self.phase == Phase::Metallib {
            let p = ShaderPipeline::for_native_export(root).map_err(|e| e.to_string())?;
            let ns = root.join(p.converter_fingerprint());
            if ns.try_exists().map_err(|e| e.to_string())? {
                return Err(format!(
                    "use a fresh build directory, namespace already exists at {}",
                    ns.display()
                ));
            }
            if let Some(mib) = self.msl_cache_mib {
                p.enable_msl_reuse(mib).map_err(|e| e.to_string())?;
            }
            return Ok(Some(p));
        }
        let p = ShaderPipeline::with_policy(
            CacheConfig {
                disk_dir: Some(root.clone()),
                memory_limit_bytes: 0,
            },
            BackendKind::CacheOnly,
            CompilerPolicy::Native,
        )
        .map_err(|e| e.to_string())?;
        if p.cache().fallback_dir().is_some() {
            return Err("disable fallback with PORT_SHADER_CACHE_FALLBACK=0".into());
        }
        Ok(Some(p))
    }
}

fn run(opts: Options, output: impl Write) -> Result<u8, String> {
    let input = Manifest::inventory(&opts.dir).map_err(|e| e.to_string())?;
    let digest = report::hex(&input.records_sha256);
    if opts.expected.as_ref().is_some_and(|want| want != &digest) {
        return Err(format!("records.aw2m SHA-256 mismatch, got {digest}"));
    }
    let target = native_target().map_err(|e| e.to_string())?;
    let pipeline = opts.pipeline()?;
    let ns = pipeline.as_ref().map(ShaderPipeline::converter_fingerprint);
    let baseline = opts
        .against
        .as_ref()
        .map(|file| {
            let bytes = fs::read(file).map_err(|e| format!("reading build report: {e}"))?;
            Baseline::load(
                &bytes,
                &digest,
                ns,
                &audit::target_name(target),
                input.frames.len(),
            )
        })
        .transpose()?;
    let report = audit::scan(
        input,
        opts.phase,
        target,
        pipeline.as_ref(),
        baseline.as_ref(),
        opts.load.then(device::Device::open).transpose()?.as_ref(),
        opts.jobs,
    );
    report.print();
    if opts.json {
        let mut writer = io::BufWriter::new(output);
        serde_json::to_writer(&mut writer, &report).map_err(|e| e.to_string())?;
        writer
            .write_all(b"\n")
            .and_then(|_| writer.flush())
            .map_err(|e| e.to_string())?;
    }
    Ok(if report.complete { 0 } else { 4 })
}

// Surface offline Metal diagnostics, including warnings from successful tools.
struct Warnings;
impl log::Log for Warnings {
    fn enabled(&self, meta: &log::Metadata<'_>) -> bool {
        meta.level() <= log::Level::Warn
    }
    fn log(&self, r: &log::Record<'_>) {
        if self.enabled(r.metadata()) {
            eprintln!("{}: {}", r.level(), r.args());
        }
    }
    fn flush(&self) {}
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() == 1 && (args[0] == "-h" || args[0] == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let _ = log::set_logger(&Warnings);
    log::set_max_level(log::LevelFilter::Warn);
    match Options::parse(args).and_then(|opts| run(opts, io::stdout().lock())) {
        Ok(code) => code.into(),
        Err(e) => {
            eprintln!("standalone-coverage failed with {e}");
            ExitCode::FAILURE
        }
    }
}
