//! End-to-end Win64 tests for the Wine 12 binding work.
//!
//! Build only the test's own PE, execute it in an isolated virtual drive
//! and check both the guest's assertions and the translation modes. These
//! programs expect the runtime's private registry and synthetic DLLs.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

mod guest_corpus_common;
#[path = "os_guests/wine/mod.rs"]
mod bindings;
#[path = "os_guests/wine/ordinal_pass/mod.rs"]
mod ordinal_pass;
#[path = "os_guests/wine_abi/paired.rs"]
mod paired;

use guest_corpus_common::{compile_c_guest, find_zig, run_guest_both_modes, TempDir};
use std::path::Path;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(45);

fn write_guest_header(dir: &Path) {
    std::fs::write(
        dir.join("check.h"),
        concat!(
            include_str!("os_guests/check.h"),
            "\n",
            include_str!("os_guests/wine/runtime.h")
        ),
    )
    .unwrap();
}

fn run_core_guest(name: &str, source: &str, libs: &[&str]) {
    let zig = find_zig().expect("wine_guest_corpus requires Zig on PATH or in ZIG");
    let tmp = TempDir::new(name);
    write_guest_header(tmp.path());
    let exe = compile_c_guest(&zig, tmp.path(), name, source, libs);
    run_guest_both_modes(name, &exe, tmp.path(), &[&format!("PASS {name}")], TIMEOUT);
}
