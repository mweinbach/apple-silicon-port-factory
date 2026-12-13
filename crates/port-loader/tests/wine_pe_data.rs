//! Walk every builtin's raw PE export table inside a freshly compiled Windows guest.
//!
//! Run this ignored target with Zig installed. Each mode starts a separate process
//! so neither a cached export address nor a successful lookup in a prior run can
//! satisfy the checks. This tests linkage and selected data semantics only.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

mod guest_corpus_common;
#[path = "../src/builtin_image/ordinal_limits.rs"]
mod ordinal_limits;

use guest_corpus_common::{assert_clean_run, find_zig, prewarm_aot, run_guest, ExecMode, TempDir};
use pe_image::{ImportName, Pe};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{c_char, c_void};
use std::fmt::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

// Classify the linked registry independently of the loader's Mach-O parser.
// Immutable objects in __TEXT,__const are data too. Only group numbers, never
// addresses from this test process, are passed to the Windows guest.
fn text_section() -> Range<usize> {
    unsafe extern "C" {
        static _mh_execute_header: u8;
        fn getsectiondata(
            header: *const c_void,
            segment: *const c_char,
            section: *const c_char,
            size: *mut usize,
        ) -> *const u8;
    }
    let mut len = 0;
    // SAFETY: dyld provides this executable's header throughout the process.
    let ptr = unsafe {
        getsectiondata(
            std::ptr::addr_of!(_mh_execute_header).cast(),
            c"__TEXT".as_ptr(),
            c"__text".as_ptr(),
            &mut len,
        )
    };
    assert!(!ptr.is_null() && len > 0);
    ptr as usize..ptr as usize + len
}

// Recognize the registry's canonical internal keys independently of the
// name-filtering code under test. A hidden key must have its matching slot.
fn hidden_ordinal(name: &str) -> Option<u16> {
    let number = name.strip_prefix('#')?;
    let ordinal = number.parse::<u16>().ok()?;
    (ordinal != 0 && number == ordinal.to_string()).then_some(ordinal)
}

fn write_catalog(dir: &Path) -> String {
    let code = text_section();
    let mut modules = String::new();
    let mut keys = String::new();
    let mut slots = String::new();
    let mut objects = BTreeMap::new();
    let mut key_count = 0;
    let mut slot_count = 0;
    let mut name_count = 0;
    let mut data_count = 0;
    let mut data_slots = 0;
    let mut code_aliases = 0;
    let dlls = win32_rt::builtin_dlls();
    for dll in dlls {
        let start = key_count;
        let mut names = BTreeMap::new();
        let mut functions = BTreeMap::new();
        let mut entries = dll.image_exports().collect::<Vec<_>>();
        // A literal "#N" is an internal registry key, never a PE name.
        entries.sort_by_key(|e| (hidden_ordinal(e.name).is_some(), e.name));
        let mut named = 0;
        for e in &entries {
            assert!(!e.ptr.0.is_null());
            assert!(e.name.bytes().all(|b| b.is_ascii_graphic()));
            let addr = e.ptr.0 as usize;
            let data = !code.contains(&addr);
            let primary = dll
                .ordinals
                .iter()
                .find(|&&(_, name)| name == e.name)
                .map_or(0, |p| p.0);
            let id = if data {
                data_count += 1;
                *objects.entry(addr).or_insert(key_count)
            } else if dll.name == "ntdll.dll" {
                // NTDLL has name-specific entry instructions even for aliases.
                key_count
            } else {
                *functions.entry(addr).or_insert(key_count)
            };
            if !data && id != key_count {
                code_aliases += 1;
            }
            if let Some(slot) = hidden_ordinal(e.name) {
                assert!(
                    dll.ordinals.contains(&(slot, e.name)),
                    "{}!{}",
                    dll.name,
                    e.name
                );
            } else {
                named += 1;
            }
            assert!(
                names.insert(e.name, (key_count, data)).is_none(),
                "duplicate {}!{}",
                dll.name,
                e.name
            );
            writeln!(
                keys,
                "{{{:?}, {id}, {primary}, {}}},",
                e.name,
                u8::from(data)
            )
            .unwrap();
            key_count += 1;
        }
        let mut limit = ordinal_limits::FIXED_ORDINAL_LIMITS
            .iter()
            .filter(|(provider, _)| port_manifest::canonical_dll(provider) == dll.name)
            .map(|&(_, n)| n)
            .max()
            .unwrap_or(0);
        for &(number, name) in dll.ordinals {
            let (index, data) = names[name];
            if data {
                data_slots += 1;
            }
            limit = limit.max(number);
            writeln!(slots, "{{{number}, {index}}},").unwrap();
        }
        writeln!(
            modules,
            "{{{:?}, {start}, {named}, {}, {slot_count}, {}, {limit}}},",
            dll.name,
            entries.len(),
            dll.ordinals.len()
        )
        .unwrap();
        name_count += named;
        slot_count += dll.ordinals.len();
    }
    // Floors from the original raw-PE audit, including forwards. An empty
    // registry, a truncated walk, or a classifier treating data as code fails.
    assert!(data_count >= 1881 && data_slots >= 14 && objects.len() > 1);
    assert!(name_count >= 60603 && slot_count >= 4137 && key_count - name_count >= 202);
    let expected = format!(
        "PE modules={} names={name_count} slots={slot_count} anonymous={} data={data_count} fixed_data={data_slots} objects={} code_aliases={code_aliases}",
        dlls.len(), key_count - name_count, objects.len()
    );
    std::fs::write(
        dir.join("catalog.h"),
        format!(
            "static const struct module modules[] = {{\n{modules}}};\n\
         static const struct key keys[] = {{\n{keys}}};\n\
         static const struct slot slots[] = {{\n{slots}}};\n\
         enum {{ OBJECT_COUNT = {} }};\n",
            objects.len()
        ),
    )
    .unwrap();
    expected
}

fn compile(dir: &Path) -> PathBuf {
    let zig = find_zig().expect("wine_pe_data requires Zig on PATH or in ZIG");
    let build = |args: &[&str]| {
        let out = Command::new(&zig)
            .current_dir(dir)
            .env("ZIG_LOCAL_CACHE_DIR", dir.join("zig-cache"))
            .args(args)
            .output()
            .expect("start Zig");
        assert!(
            out.status.success(),
            "zig {args:?} failed\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    };
    std::fs::write(dir.join("check.h"), include_str!("os_guests/check.h")).unwrap();
    std::fs::write(
        dir.join("guest.c"),
        include_str!("os_guests/wine_pe_data/guest.c"),
    )
    .unwrap();
    // Import the same writable object by name and by ordinal, independent
    // of LoadLibrary / GetProcAddress. No redistributable DLL is needed.
    std::fs::write(
        dir.join("dplayx.def"),
        "LIBRARY dplayx.dll\nEXPORTS\ngdwDPlaySPRefCount DATA\npe_ref_ordinal @6 NONAME DATA\n",
    )
    .unwrap();
    build(&[
        "dlltool",
        "-m",
        "i386:x86-64",
        "-d",
        "dplayx.def",
        "-l",
        "dplayx.lib",
    ]);
    build(&[
        "cc",
        "-target",
        "x86_64-windows-gnu",
        "-O2",
        "-Wall",
        "-Wextra",
        "-Werror",
        "guest.c",
        "dplayx.lib",
        "-o",
        "guest.exe",
    ]);
    let exe = dir.join("guest.exe");
    // A C compiler is allowed to assume distinct external identifiers are
    // distinct objects. Catch a folded-away import before running the guest.
    let bytes = std::fs::read(&exe).unwrap();
    let imports = Pe::parse(&bytes).unwrap().imports().unwrap();
    let refs = &imports
        .iter()
        .find(|imp| imp.dll.eq_ignore_ascii_case("dplayx.dll"))
        .unwrap()
        .entries;
    assert!(refs.iter().any(|e| e.name == ImportName::Ordinal(6)));
    assert!(refs
        .iter()
        .any(|e| matches!(&e.name, ImportName::Name { name, .. } if name == "gdwDPlaySPRefCount")));
    exe
}

#[test]
#[ignore = "requires Zig and native macOS ASLR"]
fn builtin_export_tables() {
    let tmp = TempDir::new("wine-pe-data");
    let dir = tmp.path();
    let expected = write_catalog(dir);
    let exe = compile(dir);
    let mut layouts = BTreeSet::new();
    for mode in [
        ExecMode::LiveJit,
        ExecMode::PrewarmedAot,
        ExecMode::InterpreterLoops,
    ] {
        let cache = dir.join(format!("cache-{}", mode.label()));
        if mode == ExecMode::PrewarmedAot {
            prewarm_aot(dir, &exe, &cache);
        }
        let run = run_guest(dir, &exe, &cache, mode, Duration::from_secs(180));
        let failures: Vec<_> = run.log.lines().filter(|s| s.starts_with("FAIL:")).collect();
        assert!(failures.is_empty(), "{} {failures:?}", mode.label());
        assert_clean_run(
            "wine_pe_data",
            mode,
            &run,
            &[&expected, "PASS wine_pe_data"],
        );
        if mode == ExecMode::LiveJit {
            assert!(
                run.log.contains("block translator enabled") && !run.log.contains("blocks live")
            );
        }
        if mode == ExecMode::PrewarmedAot {
            // A cache hit on a dependency alone is insufficient.
            assert!(
                run.log.lines().any(|line| {
                    line.split_once("emu aot: guest.exe: ")
                        .is_some_and(|(_, tail)| {
                            tail.contains(" blocks live")
                                && tail.split_once('/').is_some_and(|(live, _)| {
                                    live.parse::<usize>().is_ok_and(|n| n > 0)
                                })
                        })
                }),
                "no live AOT blocks for guest.exe"
            );
        }
        let address = run
            .log
            .lines()
            .find_map(|s| s.strip_prefix("PE CRT data="))
            .expect("CRT address");
        layouts.insert(u64::from_str_radix(address, 16).expect("hex CRT address"));
        eprintln!("{} {expected}", mode.label());
    }
    assert!(
        layouts.len() >= 2,
        "no change of CRT data address across guest processes"
    );
}
