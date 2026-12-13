//! Guests that load a second, purpose-built PE. WinMM discovers drivers
//! beside the executable, whereas IMM uses the guest system directory.

use super::{find_zig, run_guest_both_modes, write_guest_header, TempDir, TIMEOUT};
use std::path::Path;
use std::process::Command;

fn build(zig: &Path, dir: &Path, args: &[&str]) {
    let output = Command::new(zig)
        .current_dir(dir)
        .env("ZIG_LOCAL_CACHE_DIR", dir.join("zig-cache"))
        .args(args)
        .output()
        .expect("spawn Zig");
    assert!(
        output.status.success(),
        "zig {args:?} failed\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn compile(zig: &Path, dir: &Path, args: &[&str]) {
    let mut flags = vec![
        "cc",
        "-target",
        "x86_64-windows-gnu",
        "-O1",
        "-Wall",
        "-Wextra",
        "-Werror",
    ];
    flags.extend_from_slice(args);
    build(zig, dir, &flags);
}

fn driver(name: &str, src: &str, provider: &str, driver_src: &str, resource: Option<&str>) {
    let zig = find_zig().expect("wine_guest_corpus requires Zig on PATH or in ZIG");
    let tmp = TempDir::new(name);
    let dir = tmp.path();
    write_guest_header(dir);
    std::fs::write(dir.join("guest.c"), src).unwrap();
    std::fs::write(dir.join("driver.c"), driver_src).unwrap();
    let mut args = vec!["-shared", "driver.c", "-o", provider];
    if let Some(rc) = resource {
        std::fs::write(dir.join("fixture.rc"), rc).unwrap();
        build(&zig, dir, &["rc", "--", "fixture.rc", "fixture.res"]);
        args.push("fixture.res");
    }
    compile(&zig, dir, &args);
    let exe = format!("{name}.exe");
    compile(
        &zig,
        dir,
        &["guest.c", "-ladvapi32", "-luser32", "-o", &exe],
    );
    run_guest_both_modes(name, &dir.join(exe), dir, &[&format!("{name} OK")], TIMEOUT);
}

#[test]
fn winmm_ports() {
    driver(
        "winmm_ports",
        include_str!("winmm_ports.c"),
        "wine12_fixture_ports.dll",
        include_str!("wine12_fixture_ports.c"),
        None,
    );
}

#[test]
fn winmm_mci_driver() {
    driver(
        "winmm_mci_driver",
        include_str!("winmm_mci_driver.c"),
        "wine12_fixture_mci.dll",
        include_str!("wine12_fixture_mci.c"),
        None,
    );
}

#[test]
fn winmm_mci_resource() {
    driver(
        "winmm_mci_resource",
        include_str!("winmm_mci_resource.c"),
        "wine12_fixture_mci_rc.dll",
        include_str!("wine12_fixture_mci_rc.c"),
        Some(include_str!("fixture.rc")),
    );
}

#[test]
fn winmm_mci_values() {
    driver(
        "winmm_mci_values",
        include_str!("winmm_mci_values.c"),
        "wine12_fixture_mci_values.dll",
        include_str!("wine12_fixture_mci_values.c"),
        Some(include_str!("values.rc")),
    );
}

fn ime(name: &str, src: &str, marker: &str) {
    let zig = find_zig().expect("wine_guest_corpus requires Zig on PATH or in ZIG");
    let tmp = TempDir::new(name);
    let dir = tmp.path();
    write_guest_header(dir);
    std::fs::write(dir.join("guest.c"), src).unwrap();
    std::fs::write(dir.join("ime.c"), include_str!("ime_provider.c")).unwrap();
    compile(&zig, dir, &["-c", "ime.c", "-o", "ime.obj"]);
    compile(
        &zig,
        dir,
        &[
            "-shared",
            "-nostdlib",
            "-Wl,--entry,DllMain",
            "ime.obj",
            "-o",
            "imefixture.dll",
        ],
    );
    if name == "imm_install" {
        std::fs::write(dir.join("ime_install.rc"), include_str!("ime_install.rc")).unwrap();
        build(
            &zig,
            dir,
            &["rc", "--", "ime_install.rc", "ime_install.res"],
        );
        compile(
            &zig,
            dir,
            &[
                "-shared",
                "-nostdlib",
                "-Wl,--entry,DllMain",
                "ime.obj",
                "ime_install.res",
                "-o",
                "imeinstall.dll",
            ],
        );
    }
    let exe = format!("{name}.exe");
    compile(&zig, dir, &["guest.c", "-luser32", "-o", &exe]);
    for tag in ["prewarm", "live-jit", "prewarmed-aot", "interpreter-loops"] {
        let system = dir.join(format!("drive_c-{tag}")).join("Windows/system32");
        std::fs::create_dir_all(&system).unwrap();
        std::fs::copy(dir.join("imefixture.dll"), system.join("imefixture.dll")).unwrap();
        if name == "imm_install" {
            std::fs::copy(dir.join("imeinstall.dll"), system.join("imeinstall.dll")).unwrap();
        }
    }
    run_guest_both_modes(name, &dir.join(exe), dir, &[marker], TIMEOUT);
}

#[test]
fn imm_provider() {
    ime(
        "imm_provider",
        include_str!("imm_provider.c"),
        "IME_PROVIDER_OK",
    );
}

#[test]
fn imm_keys() {
    ime("imm_keys", include_str!("imm_keys.c"), "IME_KEYS_OK");
}

#[test]
fn imm_legacy() {
    ime("imm_legacy", include_str!("imm_legacy.c"), "IME_LEGACY_OK");
}

#[test]
fn imm_hotkeys() {
    ime(
        "imm_hotkeys",
        include_str!("imm_hotkeys.c"),
        "IME_HOTKEYS_OK",
    );
}

#[test]
fn imm_install() {
    ime(
        "imm_install",
        include_str!("imm_install.c"),
        "IME_INSTALL_OK",
    );
}
