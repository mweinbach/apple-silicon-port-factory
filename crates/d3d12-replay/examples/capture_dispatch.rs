//! Record an authored direct dispatch without a game. See ../README.md.
#[cfg(target_os = "macos")]
#[path = "../tests/support/mod.rs"]
mod fixture;

#[cfg(target_os = "macos")]
fn main() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let usage = "usage: capture_dispatch NEW_FILE [table|static|views|arrays|volume|views-offset|words|planes|compare|stencil]";
    let file = args.next().ok_or(usage)?;
    let case = args.next().unwrap_or_else(|| "table".into());
    let case = case.to_str().ok_or("invalid fixture")?;
    if !matches!(
        case,
        "table"
            | "static"
            | "views"
            | "arrays"
            | "volume"
            | "views-offset"
            | "words"
            | "planes"
            | "compare"
            | "stencil"
    ) || args.next().is_some()
    {
        return Err(usage.into());
    }
    std::env::set_var("PORT_D3D12_DISPATCH_CAPTURE", file);
    std::env::set_var("PORT_D3D12_DISPATCH_INDEX", "1");
    std::env::remove_var("PORT_D3D12_DISPATCH_RECIPE");
    std::env::remove_var("PORT_D3D12_DISPATCH_TRIGGER");
    let cpu = fixture::record(case);
    d3d12_replay::dispatch::wait_for_capture(std::time::Duration::from_secs(30))?;
    cpu
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("dispatch capture requires macOS");
    std::process::exit(2);
}
