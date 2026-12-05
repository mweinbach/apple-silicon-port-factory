//! Offline companion to the Windows Vulkan bridge. See docs/VULKAN_STORE.md.

use dxil_metal::{
    native::parse_target,
    vulkan_store::{rebuild, Capture, Store},
};
use serde_json::json;
use std::{collections::BTreeSet, ffi::OsString, fs::File, io::BufReader, path::Path};

const HELP: &str = "\
vulkan-store inspect CAPTURE
vulkan-store request CAPTURE GROUP_KEY
vulkan-store build CAPTURE NEW_STORE --target TARGET
vulkan-store verify STORE [--target TARGET] [--capture CAPTURE] [--links RUNNER_LOG]
vulkan-store reproduce STORE CAPTURE

TARGET is an explicit deployment such as macos-26.0, ios-26.0 or ios-simulator-26.0.
Stop capture before building. The request command prints private original SPIR-V.
Reproduce explicitly recompiles the originals and compares libraries and metadata.
Only --links checks that MoltenVK linked every compiled group in a recorded run.";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn text(arg: &OsString) -> Result<&str> {
    arg.to_str()
        .ok_or_else(|| "expected UTF-8 option or key".into())
}

fn summary(
    store: &Store,
    capture_checked: bool,
    links_checked: bool,
    reproduced: bool,
) -> serde_json::Value {
    let inv = store.inventory();
    let stages: Vec<_> = inv.groups.values().flat_map(|g| &g.stages).collect();
    let libraries: BTreeSet<_> = stages.iter().map(|s| &s.metallib_sha256).collect();
    json!({
        "inventory_sha256": store.id(),
        "target": inv.target,
        "compiler": inv.compiler,
        "toolchain": inv.toolchain,
        "groups": inv.groups.len(),
        "stages": stages.len(),
        "libraries": libraries.len(),
        "source_batches": inv.source_batches.len(),
        "capture_checked": capture_checked,
        "reproduced": reproduced,
        "compiled_links_checked": links_checked,
    })
}

fn run(args: &[OsString]) -> Result<()> {
    let value = match args {
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{HELP}");
            return Ok(());
        }
        [cmd, root] if cmd == "inspect" => {
            let capture = Capture::open(Path::new(root))?;
            json!({
                "requests": capture.requests(),
                "source_batches": capture.batches(),
                "unlinked": capture.unlinked(),
            })
        }
        [cmd, root, key] if cmd == "request" => {
            serde_json::to_value(Capture::open(Path::new(root))?.request(text(key)?)?)?
        }
        [cmd, root, output, flag, target] if cmd == "build" && flag == "--target" => {
            let capture = Capture::open(Path::new(root))?;
            let store = rebuild(&capture, Path::new(output), parse_target(text(target)?)?)?;
            summary(&store, true, false, false)
        }
        [cmd, root, capture] if cmd == "reproduce" => {
            let store = Store::open(Path::new(root))?;
            store.verify_rebuild(&Capture::open(Path::new(capture))?)?;
            summary(&store, true, false, true)
        }
        [cmd, root, options @ ..] if cmd == "verify" => {
            let store = Store::open(Path::new(root))?;
            let mut seen = BTreeSet::new();
            for option in options.chunks(2) {
                let [flag, value] = option else {
                    return Err(HELP.into());
                };
                let flag = text(flag)?;
                if !seen.insert(flag) {
                    return Err(format!("repeated {flag}").into());
                }
                match flag {
                    "--target" => store.require_target(parse_target(text(value)?)?)?,
                    "--capture" => store.verify_capture(&Capture::open(Path::new(value))?)?,
                    "--links" => store.verify_links(BufReader::new(File::open(value)?))?,
                    _ => return Err(HELP.into()),
                }
            }
            summary(
                &store,
                seen.contains("--capture"),
                seen.contains("--links"),
                false,
            )
        }
        _ => return Err(HELP.into()),
    };
    serde_json::to_writer_pretty(std::io::stdout().lock(), &value)?;
    println!();
    Ok(())
}

fn main() {
    if let Err(error) = run(&std::env::args_os().skip(1).collect::<Vec<_>>()) {
        eprintln!("vulkan-store: {error}");
        std::process::exit(1);
    }
}
