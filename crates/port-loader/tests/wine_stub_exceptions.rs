//! Invoke only the catalog's explicit Wine exceptions through a real guest
//! exception frame. The ordinary corpus also probes a small fixed selection.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

mod guest_corpus_common;

use guest_corpus_common::{compile_c_guest, find_zig, run_guest_both_modes, TempDir};
use port_manifest::wine::{self, Route};
use std::{fmt::Write, time::Duration};

#[test]
#[ignore = "requires Zig and a matching ARM64 port-runner"]
fn wine_stub_exceptions() {
    let rows = wine::parse(include_str!("../../../db/wine12_exports.tsv")).unwrap();
    let mut data = String::new();
    let mut count = 0usize;
    for row in rows {
        let Route::Stub { syscall, name } = row.route else {
            continue;
        };
        // Never call a native provider through an unknown stub prototype.
        // Check all routes before compiling or running the guest.
        let (address, key) = if row.key.starts_with('#') {
            let slot = row.ordinal.unwrap();
            (win32_rt::lookup_ordinal(row.dll, slot), "NULL".to_owned())
        } else {
            (win32_rt::lookup(row.dll, row.key), format!("{:?}", row.key))
        };
        assert!(
            address.is_some_and(win32_rt::is_wine_stub),
            "expected exception for {}!{}",
            row.module,
            row.key
        );
        let module = if syscall {
            row.module.strip_suffix(".dll").unwrap()
        } else {
            row.module
        };
        let target = match name {
            Some(name) => format!("{name:?}"),
            None => format!("MAKEINTRESOURCEA({})", row.ordinal.unwrap()),
        };
        writeln!(
            data,
            "{{{:?}, {key}, {module:?}, {target}, {}, {}}},",
            row.module,
            row.ordinal.unwrap_or(0),
            u8::from(syscall)
        )
        .unwrap();
        count += 1;
    }
    assert!(count > 0);
    let temp = TempDir::new("wine_stub_exceptions");
    let dir = temp.path();
    std::fs::write(dir.join("wine-stubs.h"), data).unwrap();
    std::fs::write(
        dir.join("check.h"),
        concat!(
            include_str!("os_guests/check.h"),
            "\n",
            include_str!("os_guests/wine/runtime.h")
        ),
    )
    .unwrap();
    let name = "wine_stub_exceptions";
    let exe = compile_c_guest(
        &find_zig().expect("Zig is required"),
        dir,
        name,
        concat!(
            "#define CHECK_ALL_WINE_STUBS\n",
            include_str!("os_guests/wine/ordinal_pass/exception/exception_wine_stub.c")
        ),
        &[],
    );
    let marker = format!("PASS {name} {count}");
    run_guest_both_modes(name, &exe, dir, &[&marker], Duration::from_secs(180));
    eprintln!("{marker}");
}
