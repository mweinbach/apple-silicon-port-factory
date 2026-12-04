//! Explain an RGB10A2 discrepancy without weakening exact dispatch comparison.
//! See docs/design/UNORM_PRECISION.md. Only run trusted local snapshots.

#[cfg(target_os = "macos")]
mod fixture;
#[cfg(target_os = "macos")]
mod probe;
#[cfg(any(target_os = "macos", test))]
mod quantize;

#[cfg(target_os = "macos")]
fn main() -> Result<(), String> {
    use d3d12_replay::dispatch::Snapshot;

    let usage = "usage: unorm_precision FILE [--linear-msc] | --record-fixture NEW_FILE";
    let mut args = std::env::args_os().skip(1);
    let first = args.next().ok_or(usage)?;
    let second = args.next();
    if args.next().is_some() {
        return Err(usage.into());
    }
    if first == "--record-fixture" {
        return fixture::record(second.ok_or(usage)?.as_ref());
    }
    let linear = match second {
        None => false,
        Some(s) if s == "--linear-msc" => true,
        _ => return Err(usage.into()),
    };
    let exact = probe::diagnose(Snapshot::load(first)?, linear)?;
    if !exact.passed() {
        return Err("native exact replay failed on original packed bytes".into());
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() -> Result<(), String> {
    Err("unorm_precision requires macOS and Metal 4".into())
}
