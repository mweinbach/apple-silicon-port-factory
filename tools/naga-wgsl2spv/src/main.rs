// SPDX-License-Identifier: MIT OR Apache-2.0
use std::{env, fs, process};

use naga::{
    back::spv,
    front::wgsl,
    valid::{Capabilities, ValidationFlags, Validator},
};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() != 2 {
        eprintln!("usage: naga-wgsl2spv <in.wgsl> <out.spv>");
        process::exit(2);
    }
    let src = fs::read_to_string(&args[0]).unwrap_or_else(|e| {
        eprintln!("failed to read {}: {e}", args[0]);
        process::exit(1);
    });
    let module = wgsl::parse_str(&src).unwrap_or_else(|e| {
        eprintln!("wgsl parse failed: {}", e.emit_to_string(&src));
        process::exit(1);
    });
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|e| {
            eprintln!("wgsl validation failed: {}", e.emit_to_string(&src));
            process::exit(1);
        });
    let opts = spv::Options {
        lang_version: (1, 3),
        flags: spv::WriterFlags::empty(),
        zero_initialize_workgroup_memory: spv::ZeroInitializeWorkgroupMemoryMode::None,
        ..Default::default()
    };
    let words = spv::write_vec(&module, &info, &opts, None).unwrap_or_else(|e| {
        eprintln!("spv emit failed: {e}");
        process::exit(1);
    });
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    fs::write(&args[1], bytes).unwrap_or_else(|e| {
        eprintln!("failed to write {}: {e}", args[1]);
        process::exit(1);
    });
}
