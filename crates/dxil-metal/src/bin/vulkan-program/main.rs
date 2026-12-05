//! Build and check Metal libraries for hosts that implement a Vulkan program
//! interface. See docs/VULKAN_PROGRAMS.md. The Windows bridge uses vulkan-store.

mod build;
mod optimize;

use dxil_metal::{native::parse_target, vulkan_store::programs::Package};
use serde_json::{json, Value};
use std::{collections::BTreeSet, ffi::OsString, path::Path};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const HELP: &str = "\
vulkan-program optimize FILE --out NEW_FILE
    [--spirv-val PATH] [--target-env vulkan1.3] [--scalar-block-layout]
vulkan-program build INPUT --target TARGET --out NEW_DIR
    [--programs GROUPS.json [--label EXACT]...] [--emit-msl NEW_DIR]
    [--spirv-val PATH] [--target-env vulkan1.3] [--scalar-block-layout]
vulkan-program verify DIR [--target TARGET] [--id SHA256] [--load | --link]
vulkan-program reproduce DIR INPUT [--spirv-val PATH]

INPUT is one SPIR-V file, or a tree of .spv files with an explicit group list.
Optimize writes a separately validated SPIR-V module in the input byte order.
It reports both hashes and the number of rewrites. Build uses the bytes supplied.
Build validates each selected original before translation. TARGET is a Metal
deployment such as macos-26.0, ios-26.0 or ios-simulator-26.0. Verification
needs no shader source or build tools. Pin the inventory ID to authenticate it.
Reproduce validates the originals again and rebuilds every byte with the SDK.
--load opens every Metal entry. --link also requires a complete device pipeline.
Neither operation dispatches work or installs anything in a Vulkan driver.";

fn text(value: &OsString) -> Result<&str> {
    value
        .to_str()
        .ok_or_else(|| "expected UTF-8 argument".into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Probe {
    Files,
    Load,
    Link,
}

#[cfg(feature = "metal")]
fn on_device(package: &Package, probe: Probe) -> Result<String> {
    use objc2_metal::MTLDevice;
    let device = objc2_metal::MTLCreateSystemDefaultDevice().ok_or("no Metal device")?;
    for (label, entry) in &package.inventory().programs {
        objc2::rc::autoreleasepool(|_| {
            if probe == Probe::Link {
                package.link(&device, &entry.request)
            } else {
                package.load(&device, &entry.request).map(drop)
            }
        })
        .map_err(|e| format!("{label}: {e}"))?;
    }
    Ok(device.name().to_string())
}

#[cfg(not(feature = "metal"))]
fn on_device(_: &Package, _: Probe) -> Result<String> {
    Err("device probes require the metal Cargo feature".into())
}

fn report(package: &Package, probe: Probe, rebuilt: bool) -> Result<Value> {
    let inventory = package.inventory();
    let entries = inventory.programs.values();
    let libraries: BTreeSet<_> = entries.clone().map(|p| &p.metallib_sha256).collect();
    let modules: BTreeSet<_> = entries
        .flat_map(|p| &p.request.stages)
        .map(|s| &s.sha256)
        .collect();
    let device = if probe == Probe::Files {
        None
    } else {
        Some(on_device(package, probe)?)
    };
    Ok(json!({
        "inventory_sha256": package.id(),
        "inventory": inventory,
        "distinct_originals": modules.len(),
        "distinct_libraries": libraries.len(),
        "reproduced": rebuilt,
        "device": device,
        "loaded_programs": if probe != Probe::Files { inventory.programs.len() } else { 0 },
        "linked_programs": if probe == Probe::Link { inventory.programs.len() } else { 0 },
        "dispatched": 0
    }))
}

fn verify(root: &Path, args: &[OsString]) -> Result<Value> {
    let mut target = None;
    let mut id = None;
    let mut probe = Probe::Files;
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        match text(flag)? {
            "--target" if target.is_none() => {
                target = Some(parse_target(text(args.next().ok_or("missing target")?)?)?)
            }
            "--id" if id.is_none() => id = Some(text(args.next().ok_or("missing ID")?)?),
            "--load" if probe == Probe::Files => probe = Probe::Load,
            "--link" if probe == Probe::Files => probe = Probe::Link,
            _ => return Err(format!("unexpected verify option {flag:?}").into()),
        }
    }
    let package = Package::open(root)?;
    if target.is_some_and(|t| package.target() != t) {
        return Err("wrong Metal deployment".into());
    }
    if id.is_some_and(|i| package.id() != i) {
        return Err("wrong program inventory ID".into());
    }
    report(&package, probe, false)
}

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if matches!(&args[..], [s] if s == "--help" || s == "-h") {
        println!("{HELP}");
        return Ok(());
    }
    let [action, root, rest @ ..] = &args[..] else {
        return Err(HELP.into());
    };
    let result = match text(action)? {
        "optimize" => optimize::run(Path::new(root), rest)?,
        "build" => build::run(Path::new(root), rest)?,
        "verify" => verify(Path::new(root), rest)?,
        "reproduce" => build::reproduce(Path::new(root), rest)?,
        _ => return Err(HELP.into()),
    };
    serde_json::to_writer(std::io::stdout().lock(), &result)?;
    println!();
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("vulkan-program: {e}");
        std::process::exit(1);
    }
}
