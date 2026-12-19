//! Unit tests for the AOT translation cache (`emu::aot`).

use super::bg::{
    bg_job, clean_exit_code, delete_other_keys, evict, pid_alive, profile_merge, session_check,
    session_lock, touch, Session,
};
use super::builder::{
    build_image, build_image_with_threads, build_image_with_threads_and_limits, WorkerCaches,
};
use super::cfg_discover::{discover, discover_pe_roots, discover_with_threads, FuncMap};
use super::format::{
    codegen_hash, decode, encode, encode_with_version, module_key, read_cache_file,
    read_cache_file_in, read_cached_preferred_base_in, set_flags, AotKey, Image, BUILD_VBASE,
    FLAG_VERIFY_PENDING, FORMAT_VERSION_V5, FORMAT_VERSION_V6, FORMAT_VERSION_V7,
    FORMAT_VERSION_V8, MAX_CODE,
};
use super::runtime::{
    install_image, load_module, load_verify, Verify, DIR, FIRST_LOAD_FULL_MAX,
    FIRST_LOAD_SAMPLE_PCT, MAPPED, REVALIDATE,
};
use super::*;
use crate::emu::jit::{self, AOT_STUBS_BYTES};
use crate::emu::BlockCache;
use std::collections::HashMap;
use std::path::PathBuf;

/// `.pdata` map: chained (`UNW_FLAG_CHAININFO`, odd unwind-code count padding, two hops)
/// and indirect entries merge into their root; cyclic / out-of-image chains stay their own
/// root; gaps (leaf code) have no function.
#[test]
fn funcmap_merges_chained_unwind_entries() {
    let mut img = vec![0u8; 0x2000];
    let w16 = |img: &mut Vec<u8>, o: usize, v: u16| img[o..o + 2].copy_from_slice(&v.to_le_bytes());
    let w32 = |img: &mut Vec<u8>, o: usize, v: u32| img[o..o + 4].copy_from_slice(&v.to_le_bytes());
    w16(&mut img, 0, 0x5A4D);
    w32(&mut img, 0x3C, 0x40);
    w32(&mut img, 0x40, 0x4550);
    w16(&mut img, 0x44, 0x8664);
    w16(&mut img, 0x54, 240);
    let opt = 0x58;
    w16(&mut img, opt, 0x20B);
    w32(&mut img, opt + 108, 16);
    let rf = |img: &mut Vec<u8>, o: usize, b: u32, e: u32, u: u32| {
        w32(img, o, b);
        w32(img, o + 4, e);
        w32(img, o + 8, u);
    };
    let pdata = [
        (0x100, 0x180, 0x1800),         // root
        (0x400, 0x420, 0x1810),         // chained -> 0x100
        (0x180, 0x1A0, 0x1820),         // chained (1 code) -> 0x400 -> 0x100
        (0x200, 0x240, 0x1000 | 1),     // indirect -> entry 0 (0x100)
        (0x300, 0x340, 0x1840),         // cyclic chain
        (0x500, 0x520, 0x00FF_FFF0),    // unwind info out of the image
        (0x600, 0x640, 0x1850),         // root (EH handler flag only)
    ];
    for (i, &(b, e, u)) in pdata.iter().enumerate() {
        rf(&mut img, 0x1000 + 12 * i, b, e, u);
    }
    w32(&mut img, opt + 112 + 3 * 8, 0x1000);
    w32(&mut img, opt + 112 + 3 * 8 + 4, 12 * pdata.len() as u32);
    img[0x1800] = 0x01;
    img[0x1810] = 0x01 | 4 << 3;
    rf(&mut img, 0x1814, 0x100, 0x180, 0x1800);
    img[0x1820] = 0x01 | 4 << 3;
    img[0x1822] = 1;
    rf(&mut img, 0x1828, 0x400, 0x420, 0x1810);
    img[0x1840] = 0x01 | 4 << 3;
    rf(&mut img, 0x1844, 0x300, 0x340, 0x1840);
    img[0x1850] = 0x01 | 1 << 3;
    let fm = unsafe { FuncMap::read(img.as_ptr() as usize, img.len()) };
    assert_eq!((fm.ranges.len(), fm.chained, fm.broken, fm.functions()), (7, 3, 2, 4));
    for (rva, want) in [
        (0x100, Some(0x100)),
        (0x17F, Some(0x100)),
        (0x180, Some(0x100)),
        (0x410, Some(0x100)),
        (0x210, Some(0x100)),
        (0x310, Some(0x300)),
        (0x510, Some(0x500)),
        (0x610, Some(0x600)),
        (0x260, None),
        (0x420, None),
        (0x50, None),
    ] {
        assert_eq!(fm.root_of(rva), want, "rva {rva:#x}");
    }
}

/// Fresh scratch directory for the cache-maintenance tests.
#[cfg(test)]
fn test_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("aw2-aot-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn replay_report_requires_an_emitted_entry_and_preserves_callback_kinds() {
    use super::callbacks::write_replay_report;
    use super::format::BlockEnt;

    let dir = test_dir("replay-report");
    let fp = ImageFingerprint {
        hash: [1, 2],
        size_of_image: 0x4000,
        timestamp: 3,
        entry_rva: 0x1000,
    };
    let base = 0x2_0000_0000usize;
    let mut image = Image::default();
    image.blocks.push(BlockEnt { ip: base as u64 + 0x1000, ..BlockEnt::default() });
    let roots = [
        CallbackRoot { rva: 0x1000, kind: CallbackKind::Worker },
        CallbackRoot { rva: 0x1000, kind: CallbackKind::EhContinuation },
        CallbackRoot { rva: 0x1001, kind: CallbackKind::GenericCallback },
    ];
    let write = |name: &str, image: &Image| write_replay_report(&dir, name, &fp, base, &roots, image);
    write("probe.dll", &image).unwrap();
    let file = dir.join("callbacks").join(format!("probe.dll-{}.tsv", fp.hex()));
    let report = std::fs::read_to_string(&file).unwrap();
    assert!(report.contains(&format!("# fp={}\n", fp.hex())));
    assert!(report.ends_with("0x00001000\tworker\n0x00001000\teh_continuation\n"));
    assert!(!report.contains("0x00001001"));
    assert!(write("../probe.dll", &image).is_err());
    image.blocks_sorted = false;
    assert!(write("probe.dll", &image).is_err());
    assert_eq!(std::fs::read_to_string(file).unwrap(), report);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Crash-loop guard: a run whose lock survives (no clean exit) is a strike; the second
/// strike in a row skips AOT for one run (no lock) and starts over; live processes' locks
/// are kept (concurrent instances); a lock with the starting pid is stale (pid reuse).
#[test]
fn aot_session_guard_skips_one_run_after_two_unclean_exits() {
    let d = test_dir("session");
    let lock = |p: u32| session_lock(&d, p).exists();
    let dead = |_: u32| false;
    assert_eq!(session_check(&d, 100, dead), Session::Go { strikes: 0, stale: 0 });
    assert!(lock(100));
    // 100 crashed (lock left): first strike.
    assert_eq!(session_check(&d, 101, dead), Session::Go { strikes: 1, stale: 1 });
    assert!(!lock(100) && lock(101));
    // 101 crashed too: this run goes without AOT and creates no lock.
    assert_eq!(session_check(&d, 102, dead), Session::Skip { stale: 1 });
    assert!(!lock(101) && !lock(102));
    // The run after the skipped one starts over.
    assert_eq!(session_check(&d, 103, dead), Session::Go { strikes: 0, stale: 0 });
    // 103 exits cleanly (session_end removes its lock): no strike.
    std::fs::remove_file(session_lock(&d, 103)).unwrap();
    assert_eq!(session_check(&d, 104, dead), Session::Go { strikes: 0, stale: 0 });
    // 104 still running: a concurrent start leaves its lock alone.
    assert_eq!(session_check(&d, 105, |p| p == 104), Session::Go { strikes: 0, stale: 0 });
    assert!(lock(104) && lock(105));
    // Both crash; a later start whose pid was reused from one of them counts both.
    assert_eq!(session_check(&d, 105, dead), Session::Go { strikes: 1, stale: 2 });
    assert!(lock(105) && !lock(104));
    // Unrelated files are ignored.
    std::fs::write(d.join("session-x.lock"), "").unwrap();
    std::fs::remove_file(session_lock(&d, 105)).unwrap();
    assert_eq!(session_check(&d, 106, dead), Session::Go { strikes: 0, stale: 0 });
    assert!(d.join("session-x.lock").exists());
    assert!(clean_exit_code(0) && clean_exit_code(1) && !clean_exit_code(3) && !clean_exit_code(255));
    assert!(!clean_exit_code(0xC000_0005) && !clean_exit_code(0x8000_0003));
    assert!(pid_alive(std::process::id()) && !pid_alive(0));
    let _ = std::fs::remove_dir_all(&d);
}

/// Sweep: files unused for longer than the age limit go first, then the least recently
/// used until the rest fits the cap; only cache files (`*.aot`, `profile/*.tsv`, leftover
/// `*.tmp<pid>`) are candidates.
#[test]
fn aot_evict_removes_old_then_least_recently_used_over_cap() {
    let d = test_dir("evict");
    std::fs::create_dir_all(d.join("profile")).unwrap();
    let now = std::time::SystemTime::now();
    let day = std::time::Duration::from_secs(86400);
    let put = |rel: &str, len: usize, age: std::time::Duration| {
        let p = d.join(rel);
        std::fs::write(&p, vec![0u8; len]).unwrap();
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(now - age).unwrap();
    };
    put("a.dll-0000000000000001.aot", 100, day * 40);
    put("b.dll-0000000000000002.aot", 200, day * 2);
    put("c.dll-0000000000000003.aot", 300, day);
    put("profile/c.dll-0000000000000003.tsv", 50, day / 24);
    put("c.dll-0000000000000004.tmp4242", 10, day * 3);
    put("session-1.lock", 5, day * 90);
    put("session.strikes", 5, day * 90);
    put("notes.txt", 5, day * 90);
    let r = evict(&d, now, day * 30, 400);
    // a: too old; then over the cap (560): the tmp file (3 days), b (2 days) -> 350 bytes.
    assert_eq!(r, [3, 310, 2, 350]);
    for (rel, there) in [
        ("a.dll-0000000000000001.aot", false),
        ("b.dll-0000000000000002.aot", false),
        ("c.dll-0000000000000004.tmp4242", false),
        ("c.dll-0000000000000003.aot", true),
        ("profile/c.dll-0000000000000003.tsv", true),
        ("session-1.lock", true),
        ("session.strikes", true),
        ("notes.txt", true),
    ] {
        assert_eq!(d.join(rel).exists(), there, "{rel}");
    }
    // Within limits: nothing to do.
    assert_eq!(evict(&d, now, day * 30, 400), [0, 0, 2, 350]);
    // touch() makes a file the most recently used.
    touch(&d.join("c.dll-0000000000000003.aot"));
    assert_eq!(evict(&d, now + std::time::Duration::from_secs(1), day * 30, 300), [1, 50, 1, 300]);
    assert!(d.join("c.dll-0000000000000003.aot").exists());
    let _ = std::fs::remove_dir_all(&d);
}

/// After a write, only the same module's caches with other keys are removed.
#[test]
fn aot_delete_other_keys_only_touches_the_module() {
    let d = test_dir("keys");
    let names = [
        "m.dll-0123456789abcdef.aot",
        "m.dll-fedcba9876543210.aot",
        "m.dll-0123.aot",
        "m.dll-0123456789abcdeg.aot",
        "m.dll.x-0123456789abcdef.aot",
        "n.dll-0123456789abcdef.aot",
        "m.dll-0123456789abcdef.tsv",
    ];
    for n in names {
        std::fs::write(d.join(n), "x").unwrap();
    }
    let keep = d.join("m.dll-fedcba9876543210.aot");
    assert_eq!(delete_other_keys(&d, "m.dll", &keep), 1);
    for n in names {
        assert_eq!(d.join(n).exists(), n != "m.dll-0123456789abcdef.aot", "{n}");
    }
    assert_eq!(delete_other_keys(&d, "m.dll", &keep), 0);
    let _ = std::fs::remove_dir_all(&d);
}

/// Header flags round-trip and can be rewritten in place (checksum follows); the
/// first-load verify selection is full below the block limit, a ~2% sample above it.
#[test]
fn aot_verify_pending_flag_and_first_load_selection() {
    let key = AotKey { image_base: 0x1_4000_0000, image_size: 0x1000, codegen_hash: 7, ..AotKey::default() };
    let mut b = encode("m.dll", &key, &Image::default(), FLAG_VERIFY_PENDING);
    let (n, k, _, f) = decode(&b).expect("decodes");
    assert!(n == "m.dll" && k == key && f == FLAG_VERIFY_PENDING);
    assert!(set_flags(&mut b, 0));
    let (n, k, _, f) = decode(&b).expect("decodes after the flag rewrite");
    assert!(n == "m.dll" && k == key && f == 0);
    b[20] ^= 1;
    assert!(decode(&b).is_none(), "checksum must cover the header");
    assert!(!set_flags(&mut [0u8; 8], 0));
    assert_eq!(load_verify(false, false, 10, 1), Verify::None);
    assert_eq!(load_verify(true, false, 1 << 20, 1), Verify::All);
    assert_eq!(load_verify(false, true, FIRST_LOAD_FULL_MAX - 1, 1), Verify::All);
    let s = load_verify(false, true, FIRST_LOAD_FULL_MAX, 1);
    assert_eq!(s, Verify::Sample { pct: FIRST_LOAD_SAMPLE_PCT, seed: 1 });
    let picked = (0..100_000u64).filter(|&i| s.picks(0x1_4000_0000 + i * 16)).count();
    assert!((1_500..=2_500).contains(&picked), "{picked} of 100000 sampled");
    let other = Verify::Sample { pct: FIRST_LOAD_SAMPLE_PCT, seed: 2 };
    assert!((0..100_000u64).any(|i| s.picks(i * 16) != other.picks(i * 16)), "seed must change the sample");
}

/// Profile merge adds counts and halves them (rounding up, once per merge) past the cap.
#[test]
fn aot_profile_merge_halves_past_the_cap() {
    let mut all: HashMap<u32, u64> = [(1, 5), (2, 1)].into_iter().collect();
    assert!(!profile_merge(&mut all, [(2, 2), (3, 1)]));
    assert_eq!((all[&1], all[&2], all[&3]), (5, 3, 1));
    // Total 2^32 + 9: halved to 2^31 + 3, 2, 1.
    assert!(profile_merge(&mut all, [(1, 1 << 32)]));
    assert_eq!((all[&1], all[&2], all[&3]), ((1u64 << 31) + 3, 2, 1));
    assert!(!profile_merge(&mut all, []));
    // Still over the cap after one halving: halved again at the next merge.
    assert!(profile_merge(&mut all, [(2, 3 << 32)]));
    assert!(profile_merge(&mut all, []));
    assert!(!profile_merge(&mut all, []));
}

/// Profile-free offline prewarm on an in-memory synthetic PE32+ image:
/// discovers roots from `.pdata`, `AddressOfEntryPoint`, and Export Directory (skipping
/// forwarders and non-code data exports), expands static CFG closure, writes the `.aot`
/// cache file to `PORT_AOT_DIR`, and loads it back cleanly via `activate()`.
#[test]
fn aot_prewarm_synthetic_pe_writes_and_loads_via_activate() {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            struct EnvGuard {
                port_dir: Option<std::ffi::OsString>,
                aw2_dir: Option<std::ffi::OsString>,
            }
            impl Drop for EnvGuard {
                fn drop(&mut self) {
                    match &self.port_dir {
                        Some(v) => std::env::set_var("PORT_AOT_DIR", v),
                        None => std::env::remove_var("PORT_AOT_DIR"),
                    }
                    match &self.aw2_dir {
                        Some(v) => std::env::set_var("AW2_DLL_AOT_DIR", v),
                        None => std::env::remove_var("AW2_DLL_AOT_DIR"),
                    }
                }
            }
            let _env_guard = EnvGuard {
                port_dir: std::env::var_os("PORT_AOT_DIR"),
                aw2_dir: std::env::var_os("AW2_DLL_AOT_DIR"),
            };

            let d = test_dir("prewarm");
            std::env::set_var("PORT_AOT_DIR", &d);
            std::env::remove_var("AW2_DLL_AOT_DIR");

            // Synthetic PE32+ image (16 KiB):
            //   .text  @ RVA 0x1000..0x2000 (code + trailing padding for BlockCache::fill)
            //   .rdata @ RVA 0x2000..0x3000 (Export Directory @ 0x2000, .pdata @ 0x2200)
            let mut img = vec![0u8; 0x4000];
            let w16 = |buf: &mut [u8], o: usize, v: u16| buf[o..o + 2].copy_from_slice(&v.to_le_bytes());
            let w32 = |buf: &mut [u8], o: usize, v: u32| buf[o..o + 4].copy_from_slice(&v.to_le_bytes());

            w16(&mut img, 0, 0x5A4D); // MZ
            w32(&mut img, 0x3C, 0x40); // e_lfanew
            w32(&mut img, 0x40, 0x0000_4550); // PE\0\0
            w16(&mut img, 0x44, 0x8664); // AMD64
            w16(&mut img, 0x46, 2); // NumberOfSections
            w16(&mut img, 0x54, 240); // SizeOfOptionalHeader

            let opt = 0x58;
            w16(&mut img, opt, 0x20B); // PE32+
            w32(&mut img, opt + 16, 0x1000); // AddressOfEntryPoint
            w32(&mut img, opt + 56, 0x4000); // SizeOfImage
            w32(&mut img, opt + 60, 0x400); // SizeOfHeaders
            w32(&mut img, opt + 108, 16); // NumberOfRvaAndSizes
            // DataDirectory[0]: Export Directory @ 0x2000 (size 0x80)
            w32(&mut img, opt + 112, 0x2000);
            w32(&mut img, opt + 112 + 4, 0x80);
            // DataDirectory[3]: Exception Directory (.pdata) @ 0x2200 (2 entries * 12 = 24 bytes)
            w32(&mut img, opt + 112 + 3 * 8, 0x2200);
            w32(&mut img, opt + 112 + 3 * 8 + 4, 24);

            // Section table at opt + 240 = 0x148
            let sec0 = opt + 240;
            img[sec0..sec0 + 5].copy_from_slice(b".text");
            w32(&mut img, sec0 + 8, 0x1000); // VirtualSize
            w32(&mut img, sec0 + 12, 0x1000); // VirtualAddress
            w32(&mut img, sec0 + 36, 0x6000_0020); // MEM_EXECUTE | MEM_READ | CNT_CODE

            let sec1 = sec0 + 40;
            img[sec1..sec1 + 6].copy_from_slice(b".rdata");
            w32(&mut img, sec1 + 8, 0x1000);
            w32(&mut img, sec1 + 12, 0x2000);
            w32(&mut img, sec1 + 36, 0x4000_0040); // MEM_READ | CNT_INITIALIZED_DATA

            // Code in .text:
            //   0x1000 (EntryPoint + .pdata[0]): test ecx, ecx; jz +6 (0x100a); mov eax, 1; ret; mov eax, 2; ret
            let fn0: &[u8] = &[0x85, 0xC9, 0x74, 0x06, 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3, 0xB8, 0x02, 0x00, 0x00, 0x00, 0xC3];
            img[0x1000..0x1000 + fn0.len()].copy_from_slice(fn0);
            //   0x1040 (Export Directory ONLY): lea eax, [rcx + rdx]; ret
            let fn1: &[u8] = &[0x8D, 0x04, 0x11, 0xC3];
            img[0x1040..0x1040 + fn1.len()].copy_from_slice(fn1);
            //   0x1080 (.pdata[1] ONLY): add rcx, 7; mov rax, rcx; ret
            let fn2: &[u8] = &[0x48, 0x83, 0xC1, 0x07, 0x48, 0x89, 0xC8, 0xC3];
            img[0x1080..0x1080 + fn2.len()].copy_from_slice(fn2);

            // Export Directory @ 0x2000:
            w32(&mut img, 0x2000 + 20, 3); // NumberOfFunctions
            w32(&mut img, 0x2000 + 28, 0x2030); // AddressOfFunctions
            w32(&mut img, 0x2030, 0x1040); // exported code function
            w32(&mut img, 0x2034, 0x2060); // forwarder inside export directory (must be skipped)
            w32(&mut img, 0x2038, 0x2400); // data export in .rdata (must be skipped)

            // .pdata @ 0x2200:
            w32(&mut img, 0x2200, 0x1000);
            w32(&mut img, 0x2204, 0x1020);
            w32(&mut img, 0x2208, 0x2300);
            w32(&mut img, 0x220C, 0x1080);
            w32(&mut img, 0x2210, 0x10A0);
            w32(&mut img, 0x2214, 0x2300);
            img[0x2300] = 0x01; // UNWIND_INFO version 1, flags 0

            let base = img.as_ptr() as usize;
            let size = img.len();
            assert!((0x1_0000..0x8000_0000_0000).contains(&base), "unexpected test buffer address {base:#x}");

            // Root discovery covers .pdata + EntryPoint + Exports (excluding forwarders & data)
            // and respects deterministic max_roots capping.
            assert_eq!(unsafe { discover_pe_roots(base, size, 0) }, vec![0x1000, 0x1040, 0x1080]);
            assert_eq!(unsafe { discover_pe_roots(base, size, 2) }, vec![0x1000, 0x1040]);

            let mod_name = "synth_prewarm_test.dll";
            module_mapped(mod_name, base, size);

            let reports = aot_prewarm_all_mapped(0);
            let rep = reports
                .iter()
                .find(|r| r.module == mod_name)
                .expect("synthetic module should appear in prewarm report");
            assert_eq!(rep.roots, 3, "expected 3 unique code roots");
            assert_eq!(rep.blocks, 5, "expected 5 translated blocks (3 roots + 2 CFG successors)");
            assert!(rep.code_bytes > 0);
            assert!(rep.skipped_reason.is_none(), "unexpected skip: {:?}", rep.skipped_reason);
            let cache_path = rep.cache_path.as_ref().expect("cache file path");
            assert!(cache_path.is_file(), "expected .aot cache file at {}", cache_path.display());
            assert!(cache_path.starts_with(&d), "cache file should live inside PORT_AOT_DIR");

            // Load back via activate() and confirm all 5 blocks are live in the AOT directory.
            TEST_AOT.with(|c| c.set(true));
            activate();
            for rva in [0x1000u64, 0x1004, 0x100a, 0x1040, 0x1080] {
                assert!(
                    find(base as u64 + rva).is_some(),
                    "prewarmed block at RVA {rva:#x} was not loaded by activate()"
                );
            }

            // Tear down global test registrations so the synthetic buffer can be dropped safely.
            TEST_AOT.with(|c| c.set(false));
            if let Ok(mut v) = MAPPED.lock() {
                v.retain(|m| m.name != mod_name);
            }
            {
                let _r = REVALIDATE.lock().unwrap_or_else(|e| e.into_inner());
                let mut g = DIR.write().unwrap_or_else(|e| e.into_inner());
                if let Some(dir) = g.as_mut() {
                    let gone: Vec<u32> = (0..dir.modules.len() as u32)
                        .filter(|&i| dir.modules[i as usize].name == mod_name && !dir.modules[i as usize].gone)
                        .collect();
                    for &i in &gone {
                        dir.modules[i as usize].gone = true;
                    }
                    let ips: Vec<u64> = dir.map.iter().filter(|(_, &(m, _))| gone.contains(&m)).map(|(&ip, _)| ip).collect();
                    dir.map.retain(|_, &mut (m, _)| !gone.contains(&m));
                    for ip in ips {
                        unsafe { dir.probe_sync(ip) };
                    }
                }
            }
            let _ = std::fs::remove_dir_all(&d);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Default AOT cache directory precedence: `PORT_AOT_DIR` > `AW2_DLL_AOT_DIR` >
/// `~/Library/Caches/port-factory/aot`, with legacy `~/Library/Caches/aw2-port/aot` fallback
/// only when neither override is set.
#[test]
fn aot_cache_dir_env_precedence_and_legacy_fallback() {
    struct EnvGuard {
        port_dir: Option<std::ffi::OsString>,
        aw2_dir: Option<std::ffi::OsString>,
    }
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.port_dir {
                Some(v) => std::env::set_var("PORT_AOT_DIR", v),
                None => std::env::remove_var("PORT_AOT_DIR"),
            }
            match &self.aw2_dir {
                Some(v) => std::env::set_var("AW2_DLL_AOT_DIR", v),
                None => std::env::remove_var("AW2_DLL_AOT_DIR"),
            }
        }
    }
    let _guard = EnvGuard {
        port_dir: std::env::var_os("PORT_AOT_DIR"),
        aw2_dir: std::env::var_os("AW2_DLL_AOT_DIR"),
    };

    std::env::remove_var("PORT_AOT_DIR");
    std::env::remove_var("AW2_DLL_AOT_DIR");
    assert!(cache_dir().ends_with("Library/Caches/port-factory/aot"));
    assert!(legacy_cache_dir().is_some_and(|p| p.ends_with("Library/Caches/aw2-port/aot")));

    std::env::set_var("AW2_DLL_AOT_DIR", "/tmp/legacy-aot-override");
    assert_eq!(cache_dir(), PathBuf::from("/tmp/legacy-aot-override"));
    assert!(legacy_cache_dir().is_none());

    std::env::set_var("PORT_AOT_DIR", "/tmp/port-aot-override");
    assert_eq!(cache_dir(), PathBuf::from("/tmp/port-aot-override"));
    assert!(legacy_cache_dir().is_none());

    // Verify graceful read fallback from primary dir to legacy dir.
    let root = test_dir("legacy-fallback");
    let primary = root.join("port-factory-aot");
    let legacy = root.join("aw2-port-aot");
    std::fs::create_dir_all(&primary).unwrap();
    std::fs::create_dir_all(&legacy).unwrap();
    let key = AotKey { image_base: 0x1_8000_0000, image_size: 0x2000, codegen_hash: 42, ..AotKey::default() };
    let fname = format!("sample.dll-{:016x}.aot", key.id());
    std::fs::write(legacy.join(&fname), b"legacy-payload").unwrap();

    let (hit_path, hit) = read_cache_file_in(&primary, std::slice::from_ref(&legacy), "sample.dll", &key);
    assert_eq!(hit_path, legacy.join(&fname));
    assert_eq!(hit.as_ref().map(|(b, fb)| (b.as_slice(), *fb)), Some((&b"legacy-payload"[..], true)));

    // Primary takes precedence once present.
    std::fs::write(primary.join(&fname), b"primary-payload").unwrap();
    let (hit_path, hit) = read_cache_file_in(&primary, std::slice::from_ref(&legacy), "sample.dll", &key);
    assert_eq!(hit_path, primary.join(&fname));
    assert_eq!(hit.as_ref().map(|(b, fb)| (b.as_slice(), *fb)), Some((&b"primary-payload"[..], false)));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn aot_read_cache_file_loads_from_readonly_fallback_without_writing() {
    use std::os::unix::fs::PermissionsExt;

    struct EnvGuard {
        port_dir: Option<std::ffi::OsString>,
        aw2_dir: Option<std::ffi::OsString>,
        fb_dir: Option<std::ffi::OsString>,
    }
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (k, v) in [
                ("PORT_AOT_DIR", &self.port_dir),
                ("AW2_DLL_AOT_DIR", &self.aw2_dir),
                ("PORT_AOT_FALLBACK_DIR", &self.fb_dir),
            ] {
                match v {
                    Some(val) => std::env::set_var(k, val),
                    None => std::env::remove_var(k),
                }
            }
        }
    }
    struct PermsRestore(PathBuf, PathBuf);
    impl Drop for PermsRestore {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            let _ = std::fs::set_permissions(&self.1, std::fs::Permissions::from_mode(0o644));
        }
    }

    let root = test_dir("readonly-fallback");
    let primary = root.join("writable-user");
    let fallback = root.join("readonly-bundle");
    std::fs::create_dir_all(&primary).unwrap();
    std::fs::create_dir_all(&fallback).unwrap();

    let key = AotKey { image_base: 0x1_9000_0000, image_size: 0x1000, codegen_hash: 99, ..AotKey::default() };
    let fname = format!("bundled.dll-{:016x}.aot", key.id());
    let fb_file = fallback.join(&fname);
    std::fs::write(&fb_file, b"bundled-aot-bytes").unwrap();
    let mtime_before = std::fs::metadata(&fb_file).unwrap().modified().unwrap();

    // Lock the fallback file + directory read-only so any accidental write/touch fails visibly.
    std::fs::set_permissions(&fb_file, std::fs::Permissions::from_mode(0o444)).unwrap();
    std::fs::set_permissions(&fallback, std::fs::Permissions::from_mode(0o555)).unwrap();
    let _restore = PermsRestore(fallback.clone(), fb_file.clone());

    let _env = EnvGuard {
        port_dir: std::env::var_os("PORT_AOT_DIR"),
        aw2_dir: std::env::var_os("AW2_DLL_AOT_DIR"),
        fb_dir: std::env::var_os("PORT_AOT_FALLBACK_DIR"),
    };
    std::env::set_var("PORT_AOT_DIR", &primary);
    std::env::remove_var("AW2_DLL_AOT_DIR");
    std::env::set_var("PORT_AOT_FALLBACK_DIR", &fallback);

    let (hit_path, hit) = read_cache_file("bundled.dll", &key);
    assert_eq!(hit_path, fb_file);
    assert_eq!(hit.as_ref().map(|(b, fb)| (b.as_slice(), *fb)), Some((&b"bundled-aot-bytes"[..], true)));

    // Verify zero mutation inside the read-only fallback directory.
    let entries: Vec<_> = std::fs::read_dir(&fallback).unwrap().filter_map(|e| e.ok()).collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(std::fs::metadata(&fb_file).unwrap().modified().unwrap(), mtime_before);

    drop(_env);
    drop(_restore);
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------------------------
// Helpers & tests for parallel prewarm, jump-table CFG discovery, and multi-module verification
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
struct TestEnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

#[cfg(test)]
impl TestEnvGuard {
    fn new(vars: &[&'static str]) -> Self {
        let saved = vars.iter().map(|&k| (k, std::env::var_os(k))).collect();
        Self { saved }
    }
}

#[cfg(test)]
impl Drop for TestEnvGuard {
    fn drop(&mut self) {
        for (k, v) in &self.saved {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
    }
}

#[cfg(test)]
struct TestMappedBuf {
    ptr: *mut u8,
    len: usize,
}

#[cfg(test)]
impl TestMappedBuf {
    /// Allocate an anonymous RW page-aligned buffer at a realistic 64-bit guest VA
    /// (`>= 0x1_0000_0000`, `< 1 << 47`) suitable for synthetic PE images and IAT slots.
    fn alloc(size: usize, hint: usize) -> Self {
        extern "C" {
            fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut u8;
            fn munmap(addr: *mut u8, len: usize) -> i32;
        }
        let _ = munmap;
        let len = (size + 0x3FFF) & !0x3FFF;
        // MAP_PRIVATE (0x2) | MAP_ANON (0x1000), PROT_READ | PROT_WRITE (3).
        let p = unsafe { mmap(hint as *mut u8, len, 3, 0x2 | 0x1000, -1, 0) };
        assert!(!p.is_null() && p as isize != -1, "test mmap({len:#x}) failed");
        let addr = p as usize;
        assert!(
            (0x1_0000_0000..1usize << 47).contains(&addr),
            "test mmap landed outside expected 64-bit user range: {addr:#x}"
        );
        Self { ptr: p, len }
    }

    fn base(&self) -> usize {
        self.ptr as usize
    }

    fn as_slice_mut(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

#[cfg(test)]
impl Drop for TestMappedBuf {
    fn drop(&mut self) {
        extern "C" {
            fn munmap(addr: *mut u8, len: usize) -> i32;
        }
        unsafe {
            munmap(self.ptr, self.len);
        }
    }
}

/// Write a minimal valid PE32+ header into `buf` with two sections:
/// `.text` at `[text_rva, text_rva + text_size)` and `.rdata` at `[rdata_rva, rdata_rva + rdata_size)`.
#[cfg(test)]
fn init_synth_pe(
    buf: &mut [u8],
    preferred_base: u64,
    entry_rva: u32,
    text_rva: u32,
    text_size: u32,
    rdata_rva: u32,
    rdata_size: u32,
    export_dir: Option<(u32, u32)>,
    pdata_dir: Option<(u32, u32)>,
) {
    let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

    w16(buf, 0, 0x5A4D); // MZ
    w32(buf, 0x3C, 0x40); // e_lfanew
    w32(buf, 0x40, 0x0000_4550); // PE\0\0
    w16(buf, 0x44, 0x8664); // AMD64
    w16(buf, 0x46, 2); // NumberOfSections
    w16(buf, 0x54, 240); // SizeOfOptionalHeader

    let opt = 0x58;
    w16(buf, opt, 0x20B); // PE32+
    w32(buf, opt + 16, entry_rva); // AddressOfEntryPoint
    w64(buf, opt + 24, preferred_base); // ImageBase
    w32(buf, opt + 56, buf.len() as u32); // SizeOfImage
    w32(buf, opt + 60, 0x400); // SizeOfHeaders
    w32(buf, opt + 108, 16); // NumberOfRvaAndSizes
    if let Some((rva, len)) = export_dir {
        w32(buf, opt + 112, rva);
        w32(buf, opt + 112 + 4, len);
    }
    if let Some((rva, len)) = pdata_dir {
        w32(buf, opt + 112 + 3 * 8, rva);
        w32(buf, opt + 112 + 3 * 8 + 4, len);
    }

    let sec0 = opt + 240;
    buf[sec0..sec0 + 5].copy_from_slice(b".text");
    w32(buf, sec0 + 8, text_size);
    w32(buf, sec0 + 12, text_rva);
    w32(buf, sec0 + 36, 0x6000_0020); // MEM_EXECUTE | MEM_READ | CNT_CODE

    let sec1 = sec0 + 40;
    buf[sec1..sec1 + 6].copy_from_slice(b".rdata");
    w32(buf, sec1 + 8, rdata_size);
    w32(buf, sec1 + 12, rdata_rva);
    w32(buf, sec1 + 36, 0x4000_0040); // MEM_READ | CNT_INITIALIZED_DATA
}

#[cfg(test)]
fn teardown_test_modules(names: &[&str]) {
    if let Ok(mut v) = MAPPED.lock() {
        v.retain(|m| !names.iter().any(|&n| m.name == n));
    }
    let _r = REVALIDATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut g = DIR.write().unwrap_or_else(|e| e.into_inner());
    if let Some(dir) = g.as_mut() {
        let gone: Vec<u32> = (0..dir.modules.len() as u32)
            .filter(|&i| names.iter().any(|&n| dir.modules[i as usize].name == n) && !dir.modules[i as usize].gone)
            .collect();
        for &i in &gone {
            dir.modules[i as usize].gone = true;
        }
        let ips: Vec<u64> = dir.map.iter().filter(|(_, &(m, _))| gone.contains(&m)).map(|(&ip, _)| ip).collect();
        dir.map.retain(|_, &mut (m, _)| !gone.contains(&m));
        for ip in ips {
            unsafe { dir.probe_sync(ip) };
        }
    }
}

/// Helper: encode a 7-byte RIP-relative `lea reg, [rip + disp32]` pointing to `target_va`.
#[cfg(test)]
fn emit_lea_rip(code: &mut Vec<u8>, code_base_va: u64, reg: u8, target_va: u64) {
    let rex = 0x48 | ((reg >> 3) << 2); // REX.W + REX.R
    let modrm = ((reg & 7) << 3) | 0x05; // mod=00, rm=101 (RIP-relative)
    let next_ip = code_base_va + code.len() as u64 + 7;
    let disp = (target_va as i64 - next_ip as i64) as i32;
    code.push(rex);
    code.push(0x8D);
    code.push(modrm);
    code.extend_from_slice(&disp.to_le_bytes());
}

/// Helper: encode a 6-byte RIP-relative `call qword ptr [rip + disp32]` targeting `slot_va`.
#[cfg(test)]
fn emit_call_rip_slot(code: &mut Vec<u8>, code_base_va: u64, slot_va: u64) {
    let next_ip = code_base_va + code.len() as u64 + 6;
    let disp = (slot_va as i64 - next_ip as i64) as i32;
    code.extend_from_slice(&[0xFF, 0x15]);
    code.extend_from_slice(&disp.to_le_bytes());
}

/// Pattern 1 (MSVC / Clang `rva32` image-base-relative switch tables):
/// - 1A: `cmp ecx, 3; lea rdx, [rip + __ImageBase]; ja default; mov eax, [rdx + rcx*4 + rva_tbl]; add rax, rdx; jmp rax`
/// - 1B: separate `lea rBase, [rip + __ImageBase]` + `lea r8, [rip + tbl]` + `movsxd rax, [r8 + rcx*4]` + `add rax, rBase` + `jmp rax`
/// - 1C: MSVC hoisted `__ImageBase` (`r11` undefined in dispatch block, `[r11 + rcx*4 + rva_tbl]` + `add rax, r11; jmp rax`)
#[test]
fn aot_jump_table_discovery_msvc_rva32() {
    use iced_x86::code_asm::*;

    let mut pe = TestMappedBuf::alloc(0x8000, 0x2_3000_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x3000, 0x4000, 0x3000, None, Some((0x4400, 36)));

    // --- Function 1A @ 0x1000 (MSVC classic with intervening `lea` between `cmp` and `ja`) ---
    let f1a_cases: [u32; 4] = [0x1080, 0x1090, 0x10A0, 0x10B0];
    let f1a_default: u32 = 0x10C0;
    let tbl_1a_rva: u32 = 0x4100;
    for (i, &rva) in f1a_cases.iter().enumerate() {
        buf[tbl_1a_rva as usize + i * 4..tbl_1a_rva as usize + i * 4 + 4].copy_from_slice(&rva.to_le_bytes());
    }
    // Trailing garbage word (must NOT be followed because `cmp ecx, 3; ja` caps at 4).
    buf[tbl_1a_rva as usize + 16..tbl_1a_rva as usize + 20].copy_from_slice(&0x10D0u32.to_le_bytes());

    let mut c1a = Vec::new();
    // mov eax, ecx; cmp eax, 3; lea rdx, [rip + __ImageBase]; ja default
    c1a.extend_from_slice(&[0x89, 0xC8]); // mov eax, ecx
    c1a.extend_from_slice(&[0x83, 0xF8, 0x03]); // cmp eax, 3
    emit_lea_rip(&mut c1a, base64 + 0x1000, 2 /* rdx */, base64);
    let ja_next = 0x1000 + c1a.len() as u32 + 6;
    c1a.extend_from_slice(&[0x0F, 0x87]);
    c1a.extend_from_slice(&((f1a_default as i32) - (ja_next as i32)).to_le_bytes());
    // Dispatch block: mov eax, dword ptr [rdx + rax*4 + tbl_1a_rva]; add rax, rdx; jmp rax
    let mut a = CodeAssembler::new(64).unwrap();
    a.mov(eax, dword_ptr(rdx + rax * 4 + tbl_1a_rva as i32)).unwrap();
    a.add(rax, rdx).unwrap();
    a.jmp(rax).unwrap();
    let d1a = a.assemble(base64 + 0x1000 + c1a.len() as u64).unwrap();
    c1a.extend_from_slice(&d1a);
    buf[0x1000..0x1000 + c1a.len()].copy_from_slice(&c1a);
    for (i, &rva) in f1a_cases.iter().enumerate() {
        let b = [0xB8, (10 + i as u8), 0, 0, 0, 0xC3]; // mov eax, 10+i; ret
        buf[rva as usize..rva as usize + b.len()].copy_from_slice(&b);
    }
    buf[f1a_default as usize..f1a_default as usize + 6].copy_from_slice(&[0xB8, 99, 0, 0, 0, 0xC3]);
    buf[0x10D0..0x10D6].copy_from_slice(&[0xB8, 77, 0, 0, 0, 0xC3]); // out-of-bound decoy

    // --- Function 1B @ 0x1200 (Separate `lea rBase` and `lea rTbl`, `movsxd`) ---
    let f1b_cases: [u32; 4] = [0x1280, 0x1290, 0x12A0, 0x12B0];
    let f1b_default: u32 = 0x12C0;
    let tbl_1b_rva: u32 = 0x4140;
    for (i, &rva) in f1b_cases.iter().enumerate() {
        buf[tbl_1b_rva as usize + i * 4..tbl_1b_rva as usize + i * 4 + 4].copy_from_slice(&rva.to_le_bytes());
    }
    let mut c1b = Vec::new();
    c1b.extend_from_slice(&[0x83, 0xF9, 0x04]); // cmp ecx, 4
    let jae_next = 0x1200 + c1b.len() as u32 + 6;
    c1b.extend_from_slice(&[0x0F, 0x83]); // jae default
    c1b.extend_from_slice(&((f1b_default as i32) - (jae_next as i32)).to_le_bytes());
    emit_lea_rip(&mut c1b, base64 + 0x1200, 2 /* rdx */, base64);
    emit_lea_rip(&mut c1b, base64 + 0x1200, 8 /* r8 */, base64 + tbl_1b_rva as u64);
    let mut a = CodeAssembler::new(64).unwrap();
    a.movsxd(rax, dword_ptr(r8 + rcx * 4)).unwrap();
    a.add(rax, rdx).unwrap();
    a.jmp(rax).unwrap();
    c1b.extend_from_slice(&a.assemble(base64 + 0x1200 + c1b.len() as u64).unwrap());
    buf[0x1200..0x1200 + c1b.len()].copy_from_slice(&c1b);
    for (i, &rva) in f1b_cases.iter().enumerate() {
        buf[rva as usize..rva as usize + 6].copy_from_slice(&[0xB8, (20 + i as u8), 0, 0, 0, 0xC3]);
    }
    buf[f1b_default as usize..f1b_default as usize + 6].copy_from_slice(&[0xB8, 98, 0, 0, 0, 0xC3]);

    // --- Function 1C @ 0x1400 (MSVC hoisted `__ImageBase` in r11, undefined in this block) ---
    let f1c_cases: [u32; 3] = [0x1480, 0x1490, 0x14A0];
    let f1c_default: u32 = 0x14B0;
    let tbl_1c_rva: u32 = 0x4180;
    for (i, &rva) in f1c_cases.iter().enumerate() {
        buf[tbl_1c_rva as usize + i * 4..tbl_1c_rva as usize + i * 4 + 4].copy_from_slice(&rva.to_le_bytes());
    }
    let mut c1c = Vec::new();
    c1c.extend_from_slice(&[0x83, 0xF9, 0x02]); // cmp ecx, 2
    let ja_next = 0x1400 + c1c.len() as u32 + 6;
    c1c.extend_from_slice(&[0x0F, 0x87]); // ja default
    c1c.extend_from_slice(&((f1c_default as i32) - (ja_next as i32)).to_le_bytes());
    let mut a = CodeAssembler::new(64).unwrap();
    a.mov(eax, dword_ptr(r11 + rcx * 4 + tbl_1c_rva as i32)).unwrap();
    a.add(rax, r11).unwrap();
    a.jmp(rax).unwrap();
    c1c.extend_from_slice(&a.assemble(base64 + 0x1400 + c1c.len() as u64).unwrap());
    buf[0x1400..0x1400 + c1c.len()].copy_from_slice(&c1c);
    for (i, &rva) in f1c_cases.iter().enumerate() {
        buf[rva as usize..rva as usize + 6].copy_from_slice(&[0xB8, (30 + i as u8), 0, 0, 0, 0xC3]);
    }
    buf[f1c_default as usize..f1c_default as usize + 6].copy_from_slice(&[0xB8, 97, 0, 0, 0, 0xC3]);

    // .pdata entries for the 3 functions.
    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    for (i, (s, e)) in [(0x1000u32, 0x1100u32), (0x1200, 0x1300), (0x1400, 0x1500)].iter().enumerate() {
        w32(buf, 0x4400 + i * 12, *s);
        w32(buf, 0x4400 + i * 12 + 4, *e);
        w32(buf, 0x4400 + i * 12 + 8, 0x4500);
    }
    buf[0x4500] = 0x01; // UNWIND_INFO v1

    let mut bc = Box::new(BlockCache::new());
    let (ips, clos) = unsafe { discover(&mut *bc, base, pe.len, &[0x1000, 0x1200, 0x1400], 2) };
    assert_eq!(clos.jt_tables, 3, "expected 3 MSVC rva32 jump tables discovered");
    assert_eq!(clos.jt_targets, 11, "expected 4 + 4 + 3 = 11 unique jump-table targets");
    for &rva in f1a_cases.iter().chain(f1b_cases.iter()).chain(f1c_cases.iter()) {
        assert!(ips.contains(&(base64 + rva as u64)), "missing switch case RVA {rva:#x}");
    }
    assert!(
        !ips.contains(&(base64 + 0x10D0)),
        "out-of-bounds 5th entry (past `cmp eax, 3; ja`) must NOT be followed"
    );
}

/// Pattern 2 (direct 64-bit pointer tables):
/// - 2A: `cmp ecx, 3; ja default; lea r8, [rip + tbl]; jmp qword ptr [r8 + rcx*8]`
/// - 2B: unbounded `lea r8, [rip + tbl]; mov rax, qword ptr [r8 + rcx*8]; jmp rax` (stops at 0)
#[test]
fn aot_jump_table_discovery_direct_ptr64() {
    use iced_x86::code_asm::*;

    let mut pe = TestMappedBuf::alloc(0x8000, 0x2_3100_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x3000, 0x4000, 0x3000, None, Some((0x4400, 24)));

    // --- 2A @ 0x1000: bounded `jmp qword ptr [r8 + rcx*8]` ---
    let f2a_cases: [u32; 4] = [0x1080, 0x1090, 0x10A0, 0x10B0];
    let f2a_default: u32 = 0x10C0;
    let tbl_2a_rva: u32 = 0x4100;
    for (i, &rva) in f2a_cases.iter().enumerate() {
        let va = base64 + rva as u64;
        buf[tbl_2a_rva as usize + i * 8..tbl_2a_rva as usize + i * 8 + 8].copy_from_slice(&va.to_le_bytes());
    }
    let mut c2a = Vec::new();
    c2a.extend_from_slice(&[0x83, 0xF9, 0x03]); // cmp ecx, 3
    let ja_next = 0x1000 + c2a.len() as u32 + 6;
    c2a.extend_from_slice(&[0x0F, 0x87]);
    c2a.extend_from_slice(&((f2a_default as i32) - (ja_next as i32)).to_le_bytes());
    emit_lea_rip(&mut c2a, base64 + 0x1000, 8 /* r8 */, base64 + tbl_2a_rva as u64);
    let mut a = CodeAssembler::new(64).unwrap();
    a.jmp(qword_ptr(r8 + rcx * 8)).unwrap();
    c2a.extend_from_slice(&a.assemble(base64 + 0x1000 + c2a.len() as u64).unwrap());
    buf[0x1000..0x1000 + c2a.len()].copy_from_slice(&c2a);
    for (i, &rva) in f2a_cases.iter().enumerate() {
        buf[rva as usize..rva as usize + 6].copy_from_slice(&[0xB8, i as u8, 0, 0, 0, 0xC3]);
    }
    buf[f2a_default as usize..f2a_default as usize + 6].copy_from_slice(&[0xB8, 99, 0, 0, 0, 0xC3]);

    // --- 2B @ 0x1200: unbounded `mov rax, qword ptr [r8 + rcx*8]; jmp rax` (stops at zero entry) ---
    let f2b_cases: [u32; 3] = [0x1280, 0x1290, 0x12A0];
    let tbl_2b_rva: u32 = 0x4180;
    for (i, &rva) in f2b_cases.iter().enumerate() {
        let va = base64 + rva as u64;
        buf[tbl_2b_rva as usize + i * 8..tbl_2b_rva as usize + i * 8 + 8].copy_from_slice(&va.to_le_bytes());
    }
    // Entry 3 is 0 (terminates conservative scan); entry 4 is a decoy that must not be reached.
    let decoy = base64 + 0x12B0;
    buf[tbl_2b_rva as usize + 32..tbl_2b_rva as usize + 40].copy_from_slice(&decoy.to_le_bytes());
    let mut c2b = Vec::new();
    emit_lea_rip(&mut c2b, base64 + 0x1200, 8 /* r8 */, base64 + tbl_2b_rva as u64);
    let mut a = CodeAssembler::new(64).unwrap();
    a.mov(rax, qword_ptr(r8 + rcx * 8)).unwrap();
    a.jmp(rax).unwrap();
    c2b.extend_from_slice(&a.assemble(base64 + 0x1200 + c2b.len() as u64).unwrap());
    buf[0x1200..0x1200 + c2b.len()].copy_from_slice(&c2b);
    for (i, &rva) in f2b_cases.iter().enumerate() {
        buf[rva as usize..rva as usize + 6].copy_from_slice(&[0xB8, (10 + i as u8), 0, 0, 0, 0xC3]);
    }
    buf[0x12B0..0x12B6].copy_from_slice(&[0xB8, 77, 0, 0, 0, 0xC3]);

    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    for (i, (s, e)) in [(0x1000u32, 0x1100u32), (0x1200, 0x1300)].iter().enumerate() {
        w32(buf, 0x4400 + i * 12, *s);
        w32(buf, 0x4400 + i * 12 + 4, *e);
        w32(buf, 0x4400 + i * 12 + 8, 0x4500);
    }
    buf[0x4500] = 0x01;

    let mut bc = Box::new(BlockCache::new());
    let (ips, clos) = unsafe { discover(&mut *bc, base, pe.len, &[0x1000, 0x1200], 2) };
    assert_eq!(clos.jt_tables, 2);
    assert_eq!(clos.jt_targets, 7);
    for &rva in f2a_cases.iter().chain(f2b_cases.iter()) {
        assert!(ips.contains(&(base64 + rva as u64)), "missing ptr64 switch case RVA {rva:#x}");
    }
    assert!(!ips.contains(&(base64 + 0x12B0)), "scan must stop at zero terminator");
}

/// Pattern 3 (compact 8-bit and 16-bit index indirection tables -> 32-bit RVA jump table).
#[test]
fn aot_jump_table_discovery_compact_indirection_u8_u16() {
    use iced_x86::code_asm::*;

    let mut pe = TestMappedBuf::alloc(0x8000, 0x2_3200_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x3000, 0x4000, 0x3000, None, Some((0x4400, 24)));

    // --- 3A @ 0x1000: 8-bit indirection table (8 cases -> 3 unique handlers) ---
    let h3a: [u32; 3] = [0x1080, 0x1090, 0x10A0];
    let def3a: u32 = 0x10B0;
    let idx8_rva: u32 = 0x4100;
    let jmp3a_rva: u32 = 0x4120;
    let map8: [u8; 8] = [0, 1, 2, 1, 0, 2, 2, 1];
    buf[idx8_rva as usize..idx8_rva as usize + 8].copy_from_slice(&map8);
    for (i, &rva) in h3a.iter().enumerate() {
        buf[jmp3a_rva as usize + i * 4..jmp3a_rva as usize + i * 4 + 4].copy_from_slice(&rva.to_le_bytes());
    }
    let mut c3a = Vec::new();
    c3a.extend_from_slice(&[0x83, 0xF9, 0x07]); // cmp ecx, 7
    let ja_next = 0x1000 + c3a.len() as u32 + 6;
    c3a.extend_from_slice(&[0x0F, 0x87]);
    c3a.extend_from_slice(&((def3a as i32) - (ja_next as i32)).to_le_bytes());
    emit_lea_rip(&mut c3a, base64 + 0x1000, 2 /* rdx */, base64);
    let mut a = CodeAssembler::new(64).unwrap();
    a.movzx(eax, byte_ptr(rdx + rcx + idx8_rva as i32)).unwrap();
    a.mov(eax, dword_ptr(rdx + rax * 4 + jmp3a_rva as i32)).unwrap();
    a.add(rax, rdx).unwrap();
    a.jmp(rax).unwrap();
    c3a.extend_from_slice(&a.assemble(base64 + 0x1000 + c3a.len() as u64).unwrap());
    buf[0x1000..0x1000 + c3a.len()].copy_from_slice(&c3a);
    for (i, &rva) in h3a.iter().enumerate() {
        buf[rva as usize..rva as usize + 6].copy_from_slice(&[0xB8, i as u8, 0, 0, 0, 0xC3]);
    }
    buf[def3a as usize..def3a as usize + 6].copy_from_slice(&[0xB8, 99, 0, 0, 0, 0xC3]);

    // --- 3B @ 0x1200: 16-bit indirection table (6 cases -> 4 unique handlers) ---
    let h3b: [u32; 4] = [0x1280, 0x1290, 0x12A0, 0x12B0];
    let def3b: u32 = 0x12C0;
    let idx16_rva: u32 = 0x4160;
    let jmp3b_rva: u32 = 0x4180;
    let map16: [u16; 6] = [3, 0, 2, 1, 3, 2];
    for (i, &v) in map16.iter().enumerate() {
        buf[idx16_rva as usize + i * 2..idx16_rva as usize + i * 2 + 2].copy_from_slice(&v.to_le_bytes());
    }
    for (i, &rva) in h3b.iter().enumerate() {
        buf[jmp3b_rva as usize + i * 4..jmp3b_rva as usize + i * 4 + 4].copy_from_slice(&rva.to_le_bytes());
    }
    let mut c3b = Vec::new();
    c3b.extend_from_slice(&[0x83, 0xF9, 0x05]); // cmp ecx, 5
    let ja_next = 0x1200 + c3b.len() as u32 + 6;
    c3b.extend_from_slice(&[0x0F, 0x87]);
    c3b.extend_from_slice(&((def3b as i32) - (ja_next as i32)).to_le_bytes());
    emit_lea_rip(&mut c3b, base64 + 0x1200, 2 /* rdx */, base64);
    let mut a = CodeAssembler::new(64).unwrap();
    a.movzx(eax, word_ptr(rdx + rcx * 2 + idx16_rva as i32)).unwrap();
    a.mov(eax, dword_ptr(rdx + rax * 4 + jmp3b_rva as i32)).unwrap();
    a.add(rax, rdx).unwrap();
    a.jmp(rax).unwrap();
    c3b.extend_from_slice(&a.assemble(base64 + 0x1200 + c3b.len() as u64).unwrap());
    buf[0x1200..0x1200 + c3b.len()].copy_from_slice(&c3b);
    for (i, &rva) in h3b.iter().enumerate() {
        buf[rva as usize..rva as usize + 6].copy_from_slice(&[0xB8, (20 + i as u8), 0, 0, 0, 0xC3]);
    }
    buf[def3b as usize..def3b as usize + 6].copy_from_slice(&[0xB8, 98, 0, 0, 0, 0xC3]);

    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    for (i, (s, e)) in [(0x1000u32, 0x1100u32), (0x1200, 0x1300)].iter().enumerate() {
        w32(buf, 0x4400 + i * 12, *s);
        w32(buf, 0x4400 + i * 12 + 4, *e);
        w32(buf, 0x4400 + i * 12 + 8, 0x4500);
    }
    buf[0x4500] = 0x01;

    let mut bc = Box::new(BlockCache::new());
    let (ips, clos) = unsafe { discover(&mut *bc, base, pe.len, &[0x1000, 0x1200], 2) };
    assert_eq!(clos.jt_tables, 2);
    assert_eq!(clos.jt_targets, 7, "expected 3 + 4 unique deduplicated handlers");
    for &rva in h3a.iter().chain(h3b.iter()) {
        assert!(ips.contains(&(base64 + rva as u64)), "missing indirection handler RVA {rva:#x}");
    }
}

/// Pattern 4 (Clang/GCC PIC signed 32-bit table-base-relative offsets):
/// - 4A: `lea rcx, [rip + tbl]; movsxd rax, [rcx + rdx*4]; add rax, rcx; jmp rax` with NEGATIVE offsets (handlers before `.rdata` table)
/// - 4B: symmetric `add rcx, rax; jmp rcx` with `and edx, 3` mask bound
/// - 4C: `lea rax, [rcx + rax]; jmp rax`
#[test]
fn aot_jump_table_discovery_clang_pic_signed32() {
    use iced_x86::code_asm::*;

    let mut pe = TestMappedBuf::alloc(0x8000, 0x2_3300_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x3000, 0x4000, 0x3000, None, Some((0x4400, 36)));

    // --- 4A @ 0x1000: negative signed-32 offsets from `.rdata` table at 0x4100 back into `.text` ---
    let h4a: [u32; 4] = [0x1080, 0x1090, 0x10A0, 0x10B0];
    let def4a: u32 = 0x10C0;
    let tbl_4a_rva: u32 = 0x4100;
    for (i, &rva) in h4a.iter().enumerate() {
        let rel = (rva as i32) - (tbl_4a_rva as i32); // negative!
        assert!(rel < 0);
        buf[tbl_4a_rva as usize + i * 4..tbl_4a_rva as usize + i * 4 + 4].copy_from_slice(&rel.to_le_bytes());
    }
    let mut c4a = Vec::new();
    c4a.extend_from_slice(&[0x83, 0xFA, 0x03]); // cmp edx, 3
    let ja_next = 0x1000 + c4a.len() as u32 + 6;
    c4a.extend_from_slice(&[0x0F, 0x87]);
    c4a.extend_from_slice(&((def4a as i32) - (ja_next as i32)).to_le_bytes());
    emit_lea_rip(&mut c4a, base64 + 0x1000, 1 /* rcx */, base64 + tbl_4a_rva as u64);
    let mut a = CodeAssembler::new(64).unwrap();
    a.movsxd(rax, dword_ptr(rcx + rdx * 4)).unwrap();
    a.add(rax, rcx).unwrap();
    a.jmp(rax).unwrap();
    c4a.extend_from_slice(&a.assemble(base64 + 0x1000 + c4a.len() as u64).unwrap());
    buf[0x1000..0x1000 + c4a.len()].copy_from_slice(&c4a);
    for (i, &rva) in h4a.iter().enumerate() {
        buf[rva as usize..rva as usize + 6].copy_from_slice(&[0xB8, i as u8, 0, 0, 0, 0xC3]);
    }
    buf[def4a as usize..def4a as usize + 6].copy_from_slice(&[0xB8, 99, 0, 0, 0, 0xC3]);

    // --- 4B @ 0x1200: `and edx, 3` mask + symmetric `add rcx, rax; jmp rcx` ---
    let h4b: [u32; 4] = [0x1280, 0x1290, 0x12A0, 0x12B0];
    let tbl_4b_rva: u32 = 0x4140;
    for (i, &rva) in h4b.iter().enumerate() {
        let rel = (rva as i32) - (tbl_4b_rva as i32);
        buf[tbl_4b_rva as usize + i * 4..tbl_4b_rva as usize + i * 4 + 4].copy_from_slice(&rel.to_le_bytes());
    }
    let mut c4b = Vec::new();
    c4b.extend_from_slice(&[0x83, 0xE2, 0x03]); // and edx, 3
    emit_lea_rip(&mut c4b, base64 + 0x1200, 1 /* rcx */, base64 + tbl_4b_rva as u64);
    let mut a = CodeAssembler::new(64).unwrap();
    a.movsxd(rax, dword_ptr(rcx + rdx * 4)).unwrap();
    a.add(rcx, rax).unwrap();
    a.jmp(rcx).unwrap();
    c4b.extend_from_slice(&a.assemble(base64 + 0x1200 + c4b.len() as u64).unwrap());
    buf[0x1200..0x1200 + c4b.len()].copy_from_slice(&c4b);
    for (i, &rva) in h4b.iter().enumerate() {
        buf[rva as usize..rva as usize + 6].copy_from_slice(&[0xB8, (10 + i as u8), 0, 0, 0, 0xC3]);
    }

    // --- 4C @ 0x1400: `lea rax, [rcx + rax]; jmp rax` with `jbe` taken-edge bound ---
    let h4c: [u32; 3] = [0x1480, 0x1490, 0x14A0];
    let tbl_4c_rva: u32 = 0x4180;
    let disp_4c: u32 = 0x1430;
    for (i, &rva) in h4c.iter().enumerate() {
        let rel = (rva as i32) - (tbl_4c_rva as i32);
        buf[tbl_4c_rva as usize + i * 4..tbl_4c_rva as usize + i * 4 + 4].copy_from_slice(&rel.to_le_bytes());
    }
    let mut c4c = Vec::new();
    c4c.extend_from_slice(&[0x83, 0xFA, 0x02]); // cmp edx, 2
    let jbe_next = 0x1400 + c4c.len() as u32 + 6;
    c4c.extend_from_slice(&[0x0F, 0x86]); // jbe disp_4c
    c4c.extend_from_slice(&((disp_4c as i32) - (jbe_next as i32)).to_le_bytes());
    c4c.extend_from_slice(&[0xB8, 97, 0, 0, 0, 0xC3]); // default fallthrough
    buf[0x1400..0x1400 + c4c.len()].copy_from_slice(&c4c);

    let mut d4c = Vec::new();
    emit_lea_rip(&mut d4c, base64 + disp_4c as u64, 1 /* rcx */, base64 + tbl_4c_rva as u64);
    let mut a = CodeAssembler::new(64).unwrap();
    a.movsxd(rax, dword_ptr(rcx + rdx * 4)).unwrap();
    a.lea(rax, ptr(rcx + rax)).unwrap();
    a.jmp(rax).unwrap();
    d4c.extend_from_slice(&a.assemble(base64 + disp_4c as u64 + d4c.len() as u64).unwrap());
    buf[disp_4c as usize..disp_4c as usize + d4c.len()].copy_from_slice(&d4c);
    for (i, &rva) in h4c.iter().enumerate() {
        buf[rva as usize..rva as usize + 6].copy_from_slice(&[0xB8, (20 + i as u8), 0, 0, 0, 0xC3]);
    }

    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    for (i, (s, e)) in [(0x1000u32, 0x1100u32), (0x1200, 0x1300), (0x1400, 0x1500)].iter().enumerate() {
        w32(buf, 0x4400 + i * 12, *s);
        w32(buf, 0x4400 + i * 12 + 4, *e);
        w32(buf, 0x4400 + i * 12 + 8, 0x4500);
    }
    buf[0x4500] = 0x01;

    let mut bc = Box::new(BlockCache::new());
    let (ips, clos) = unsafe { discover(&mut *bc, base, pe.len, &[0x1000, 0x1200, 0x1400], 2) };
    assert_eq!(clos.jt_tables, 3);
    assert_eq!(clos.jt_targets, 11);
    for &rva in h4a.iter().chain(h4b.iter()).chain(h4c.iter()) {
        assert!(ips.contains(&(base64 + rva as u64)), "missing Clang PIC case RVA {rva:#x}");
    }
}

/// Soundness / negative tests for jump-table discovery:
/// - IAT jump thunk (`jmp qword ptr [rip + slot]`) must NOT be mistaken for a jump table;
/// - Virtual-call dispatch (`mov rax, [rcx]; jmp qword ptr [rax + 0x10]`) must NOT trigger;
/// - A jump-table entry pointing into another `.pdata` function stops the scan cleanly.
#[test]
fn aot_jump_table_discovery_ignores_non_switch_indirect_branches() {
    use iced_x86::code_asm::*;

    let mut pe = TestMappedBuf::alloc(0x8000, 0x2_3400_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x3000, 0x4000, 0x3000, None, Some((0x4400, 48)));

    // 1. IAT jump thunk @ 0x1000: `jmp qword ptr [rip + 0x4100]`
    let iat_slot = base64 + 0x4100;
    let target_in_text = base64 + 0x1080;
    buf[0x4100..0x4108].copy_from_slice(&target_in_text.to_le_bytes());
    let disp = (iat_slot as i64 - (base64 + 0x1006) as i64) as i32;
    buf[0x1000..0x1002].copy_from_slice(&[0xFF, 0x25]);
    buf[0x1002..0x1006].copy_from_slice(&disp.to_le_bytes());
    buf[0x1080..0x1086].copy_from_slice(&[0xB8, 1, 0, 0, 0, 0xC3]);

    // 2. Vtable jump @ 0x1100: `mov rax, [rcx]; jmp qword ptr [rax + 0x10]`
    let mut a = CodeAssembler::new(64).unwrap();
    a.mov(rax, qword_ptr(rcx)).unwrap();
    a.jmp(qword_ptr(rax + 0x10)).unwrap();
    let vtbl = a.assemble(base64 + 0x1100).unwrap();
    buf[0x1100..0x1100 + vtbl.len()].copy_from_slice(&vtbl);

    // 3. Switch @ 0x1200 whose 3rd entry crosses into another `.pdata` function @ 0x1300.
    let tbl_rva: u32 = 0x4200;
    for (i, &rva) in [0x1280u32, 0x1290, 0x1300, 0x12A0].iter().enumerate() {
        let va = base64 + rva as u64;
        buf[tbl_rva as usize + i * 8..tbl_rva as usize + i * 8 + 8].copy_from_slice(&va.to_le_bytes());
    }
    let mut c3 = Vec::new();
    emit_lea_rip(&mut c3, base64 + 0x1200, 8 /* r8 */, base64 + tbl_rva as u64);
    let mut a = CodeAssembler::new(64).unwrap();
    a.jmp(qword_ptr(r8 + rcx * 8)).unwrap();
    c3.extend_from_slice(&a.assemble(base64 + 0x1200 + c3.len() as u64).unwrap());
    buf[0x1200..0x1200 + c3.len()].copy_from_slice(&c3);
    for &rva in &[0x1280u32, 0x1290, 0x12A0, 0x1300] {
        buf[rva as usize..rva as usize + 6].copy_from_slice(&[0xB8, 5, 0, 0, 0, 0xC3]);
    }

    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    for (i, (s, e)) in [(0x1000u32, 0x10C0u32), (0x1100, 0x1140), (0x1200, 0x12E0), (0x1300, 0x1340)].iter().enumerate() {
        w32(buf, 0x4400 + i * 12, *s);
        w32(buf, 0x4400 + i * 12 + 4, *e);
        w32(buf, 0x4400 + i * 12 + 8, 0x4500);
    }
    buf[0x4500] = 0x01;

    let mut bc = Box::new(BlockCache::new());
    let (ips, clos) = unsafe { discover(&mut *bc, base, pe.len, &[0x1000, 0x1100, 0x1200], 2) };
    assert_eq!(clos.jt_tables, 1, "only the real switch table should be discovered");
    assert_eq!(clos.jt_targets, 2, "scan must stop at the cross-function entry 0x1300");
    assert!(!ips.contains(&target_in_text), "IAT thunk must not trigger jump-table discovery");
    assert!(ips.contains(&(base64 + 0x1280)) && ips.contains(&(base64 + 0x1290)));
    assert!(!ips.contains(&(base64 + 0x1300)), "cross-function entry must be rejected");
    assert!(!ips.contains(&(base64 + 0x12A0)), "scan must stop at first invalid/cross-function entry");
}

/// Regression test: `cmp reg, -1` (`imm == u64::MAX`) followed by `ja`/`jbe` must never overflow
/// when computing jump-table bounds during offline CFG discovery.
#[test]
fn aot_jump_table_discovery_handles_cmp_u64_max_without_overflow() {
    use iced_x86::code_asm::*;

    let mut pe = TestMappedBuf::alloc(0x4000, 0x2_3450_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x1000, 0x2000, 0x1000, None, None);

    let mut a = CodeAssembler::new(64).unwrap();
    let mut lbl_out = a.create_label();
    a.cmp(rax, -1i32).unwrap();
    a.ja(lbl_out).unwrap();
    a.mov(eax, 1).unwrap();
    a.ret().unwrap();
    a.set_label(&mut lbl_out).unwrap();
    a.mov(eax, 2).unwrap();
    a.ret().unwrap();
    let code = a.assemble(base64 + 0x1000).unwrap();
    buf[0x1000..0x1000 + code.len()].copy_from_slice(&code);

    let mut bc = Box::new(BlockCache::new());
    let (ips, clos) = unsafe { discover(&mut *bc, base, pe.len, &[0x1000], 2) };
    assert!(ips.contains(&(base64 + 0x1000)));
    assert_eq!(clos.jt_tables, 0);
}

#[test]
fn static_image_matches_builder_mode_and_rejects_changed_code() {
    let mut buf = vec![0u8; 0x4000];
    let base = buf.as_ptr() as usize;
    init_synth_pe(&mut buf, base as u64, 0x1000, 0x1000, 0x1000, 0x2000, 0x1000, None, None);
    let set = |yes| jit::test_set_knobs(jit::TestKnobs { aot_opt: Some(yes), ..jit::TestKnobs::NONE });
    let matches = |hash| unsafe { super::format::matches_static_image(base, 0x4000, hash) };
    for regions in [false, true] {
        set(regions);
        let hash = unsafe { module_key(base, buf.len()) }.image_hash;
        set(!regions);
        assert!(matches(hash), "runtime mode does not select the object's identity");
        buf[0x1000] ^= 1;
        assert!(!matches(hash));
        buf[0x1000] ^= 1;
        buf[0x2000] ^= 1;
        assert!(matches(hash), "ordinary mutable data is outside the code hash");
        buf[0x58 + 240 + 39] ^= 0x80;
        assert_eq!(matches(hash), !regions, "permission proof is part of the optimizing key");
        buf[0x58 + 240 + 39] ^= 0x80;
    }
    buf[0] = 0;
    let empty = unsafe { module_key(base, buf.len()) }.image_hash;
    assert!(!matches(empty), "invalid PE cannot authorize an empty hash");
    jit::test_set_knobs(jit::TestKnobs::NONE);
}

#[test]
fn static_aot_loader_retires_stale_code_on_same_address_remap() {
    use crate::emu::exec_mem::*;

    let mut buf = vec![0u8; 0x4000];
    let base = buf.as_ptr() as usize;
    let ip = base as u64 + 0x1000;
    init_synth_pe(&mut buf, base as u64, 0x1000, 0x1000, 0x1000, 0x2000, 0x1000, None, None);
    buf[0x1000..0x1006].copy_from_slice(&[0xb8, 0, 0, 0, 0, 0xc3]);
    let name = "static_hash_test.dll";
    let other = "static_replacement.dll";
    let c_name = std::ffi::CString::new(name).unwrap();
    static ENTRIES: [StaticAotEntry; 1] = [StaticAotEntry { rva: 0x1000, code_offset: 0x200, flags: 0 }];
    jit::test_set_knobs(jit::TestKnobs { aot_opt: Some(true), ..jit::TestKnobs::NONE });
    let desc = StaticAotModuleDesc {
        magic: STATIC_AOT_DESC_MAGIC,
        version: STATIC_AOT_DESC_VERSION,
        knobs: 0,
        image_base: base as u64,
        image_size: buf.len() as u64,
        image_hash: unsafe { module_key(base, buf.len()) }.image_hash,
        code_base: 0x7_0000_0000,
        code_len: 0x1000,
        enter_off: 0x40,
        lookup_rip_off: 0x100,
        flags: 0,
        entry_count: 1,
        _pad: 0,
        entries: ENTRIES.as_ptr(),
        module_name: c_name.as_ptr(),
        got_slots: core::ptr::null_mut(),
        got_entries: core::ptr::null(),
        got_count: 0,
        _got_pad: 0,
    };
    jit::test_set_knobs(jit::TestKnobs { aot_opt: Some(false), ..jit::TestKnobs::NONE });
    let hit = Some((desc.code_base + 0x200, false));
    assert!(unsafe { register_static_aot_desc(&desc) });
    module_mapped(name, base, buf.len());
    assert_eq!(lookup_static_aot(ip), hit);
    let generation = static_aot_gen();
    assert_eq!(bind_static_aot_module(name, base, buf.len()), 0);
    assert_eq!(lookup_static_aot(ip), hit);
    assert_eq!(static_aot_gen(), generation);

    buf[0x1001] = 37;
    module_mapped(name, base, buf.len());
    assert_eq!(lookup_static_aot(ip), None);
    assert_ne!(generation, static_aot_gen());
    buf[0x1001] = 0;
    module_mapped(name, base, buf.len());
    assert_eq!(lookup_static_aot(ip), hit);
    module_mapped(other, base, buf.len());
    assert_eq!(lookup_static_aot(ip), None);
    // All-zero descriptor hashes must not select the manual entry-list ABI.
    let unverified = StaticAotModuleDesc { image_hash: [0; 2], ..desc };
    assert!(unsafe { register_static_aot_desc(&unverified) });
    module_mapped(name, base, buf.len());
    assert_eq!(lookup_static_aot(ip), None);
    unregister_static_aot_for_test(name);
    teardown_test_modules(&[name, other]);
    jit::test_set_knobs(jit::TestKnobs::NONE);
}

#[test]
fn aot_regions_require_unambiguous_executable_sections() {
    let mut buf = vec![0u8; 0x4000];
    let base = buf.as_ptr() as usize;
    init_synth_pe(&mut buf, base as u64, 0x1000, 0x1000, 0x1000, 0x2000, 0x1000, None, None);
    let text = 0x58 + 240;
    let data = text + 40;
    let write = |buf: &mut [u8], off: usize, word: u32| {
        buf[off..off + 4].copy_from_slice(&word.to_le_bytes());
    };
    jit::test_set_knobs(jit::TestKnobs { aot_opt: Some(true), ..jit::TestKnobs::NONE });
    let permitted = || unsafe { region_text(base, 0x4000) };
    let expected = vec![(base + 0x1000, base + 0x2000)];
    assert_eq!(permitted(), expected);
    for flags in [
        0x2000_0020, // execute only
        0x4000_0020, // code without execute permission
        0xe000_0020, // writable
        0x6200_0020, // discardable
    ] {
        write(&mut buf, text + 36, flags);
        assert!(permitted().is_empty());
    }
    write(&mut buf, text + 36, 0x6000_0020);
    write(&mut buf, data + 36, 0xc000_0040); // writable, non-code
    // Adjacent sections are fine. Even one aliased byte removes the proof.
    assert_eq!(permitted(), expected);
    write(&mut buf, data + 12, 0x1fff);
    assert!(permitted().is_empty());
    assert_eq!(unsafe { super::format::exec_sections(base, 0x4000) }, expected);
    // Check raw-backed data extents even if their VirtualSize is zero.
    write(&mut buf, data + 8, 0);
    write(&mut buf, data + 16, 0x40);
    assert!(permitted().is_empty());
    write(&mut buf, data + 12, 0x2000);
    assert_eq!(permitted(), expected);
    // A PE need not list the two nonoverlapping sections in RVA order.
    for i in 0..40 {
        buf.swap(text + i, data + i);
    }
    assert_eq!(permitted(), expected);
    jit::test_set_knobs(jit::TestKnobs::NONE);
}

#[test]
fn aot_region_install_tracks_hooks_permissions_and_pc_spans() {
    for edge in [Interior::Jump, Interior::Proved, Interior::Conditional] {
        check_region_install(edge);
    }
}

enum Interior {
    Jump,
    Proved,
    Conditional,
}

fn check_region_install(edge: Interior) {
    let conditional = matches!(edge, Interior::Proved);
    let dynamic = matches!(edge, Interior::Conditional);
    let mut pe = TestMappedBuf::alloc(0x4000, 0x2_3580_0000);
    let base = pe.base();
    let root = base as u64 + 0x1000;
    let mut bytes = vec![0xb8, 0x10, 0, 0, 0]; // mov eax, 16
    if dynamic {
        bytes = vec![0x83, 0xf9, 3, 0x74, 8]; // cmp ecx,3 / je high
    } else if conditional {
        // The never-taken target is the second RET. The actual fallthrough
        // is independently hookable even after the conditional disappears.
        bytes.extend([0x83, 0xf8, 16, 0x75, 8]); // cmp eax, 16 / jne ret
    } else {
        bytes.extend([0xeb, 1, 0xcc]); // jmp tail / int3
    }
    let tail = root + bytes.len() as u64;
    if dynamic {
        bytes.extend([
            0x83, 0xfa, 7, 0x75, 3, // cmp edx,7 / jne high
            0x39, 0xf6, 0xc3,       // cmp esi,esi / ret
            0x39, 0xf6, 0xc3,       // high: cmp esi,esi / ret
        ]);
    } else {
        bytes.extend([
            0x83, 0xc0, 2, 0x85, 0xc9, 0x74, 1, 0xc3, 0xc3, // add / test / jz / ret / ret
        ]);
    }
    let buf = pe.as_slice_mut();
    init_synth_pe(buf, base as u64, 0x1000, 0x1000, 0x1000, 0x2000, 0x1000, None, None);
    buf[0x1000..0x1000 + bytes.len()].copy_from_slice(&bytes);
    let low = tail + if dynamic { 5 } else { 7 };
    let ips = [root, tail, low, tail + 8];
    jit::test_set_knobs(jit::TestKnobs {
        aot_opt: Some(true), budget_be: Some(true), budget_light: Some(dynamic), ..jit::TestKnobs::NONE
    });
    TEST_AOT.with(|c| c.set(true));
    TEST_VERIFY.with(|c| c.set(Some(1)));
    let build = |map| {
        let mut pool = WorkerCaches::new();
        let (found, _) = unsafe { discover_with_threads(&mut pool, base, 0x4000, &[0x1000], 4, 1) };
        assert_eq!(found, ips);
        unsafe {
            super::builder::build_image_with_threads_pcmap(
                &mut pool, &ips, BUILD_VBASE, super::format::AOT_BANK_SPAN, MAX_CODE, 1, None, map,
            ).unwrap()
        }
    };
    let key = unsafe { module_key(base, 0x4000) };
    let (img, spans) = build(true);
    assert_eq!(img.opt.regions, 1);
    assert_eq!(img.opt.joins, 1);
    assert_eq!(img.opt.decisions, usize::from(dynamic));
    assert_eq!(img.opt.folded, usize::from(!dynamic));
    assert_eq!(img.opt.removed, usize::from(!dynamic) + usize::from(conditional));
    assert_eq!(img.opt.branches, usize::from(conditional));
    assert_eq!(img.blocks[0].guest, if dynamic { 4 } else if conditional { 6 } else { 5 });
    assert!(img.assume_of(&img.blocks[0]).contains(&(tail, false)));
    let tail_slot = if conditional { 3 } else { 2 };
    if dynamic {
        // A single native CCMP may represent the interior branch and
        // following comparison. The span must include both guest slots.
        assert!(spans[0].4.iter().any(|s| {
            (s.guest_ip == tail && s.op_index == tail_slot)
                || (s.guest_ip == tail - 2 && s.op_index == tail_slot - 1 && s.guest_count == 2)
        }));
    } else {
        assert!(spans[0].4.iter().any(|s| s.guest_ip == tail && s.op_index == tail_slot));
    }
    assert!(!spans[0].4.iter().any(|s| s.guest_ip == tail - 1));
    let name = "region-test.dll";
    let encoded = encode(name, &key, &img, 0);
    assert_eq!(encoded, encode(name, &key, &build(false).0, 0));

    // The key must change even though .text bytes are identical.
    let section_flags_hi = 0x58 + 240 + 39;
    buf[section_flags_hi] |= 0x80;
    assert!(unsafe { region_text(base, 0x4000) }.is_empty());
    assert_ne!(unsafe { module_key(base, 0x4000) }.image_hash, key.image_hash);
    assert_eq!(build(false).0.opt.joins, 0);
    buf[section_flags_hi] &= 0x7f;

    let (_, _, image, _) = decode(&encoded).unwrap();
    let installed = unsafe { install_image(name, base, 0x4000, image, Verify::All, true) }.unwrap();
    assert_eq!((installed.live, installed.verified, installed.mismatches), (4, 4, 0));
    assert!(find(root).is_some() && find(tail).is_some());
    crate::exe::register_native_va(tail, win32_rt::msvcrt::memset as *const () as usize);
    revalidate(crate::exe::va_gen());
    let killed = was_killed_at(root);
    let unrelated = find(low).is_some();
    crate::exe::unregister_native_va(tail);
    revalidate(crate::exe::va_gen());
    let revived = find(root).is_some();
    test_uninstall();
    TEST_VERIFY.with(|c| c.set(None));
    jit::test_set_knobs(jit::TestKnobs::NONE);
    assert!(killed && unrelated && revived, "killed={killed} unrelated={unrelated} revived={revived}");
}

/// Parallel `.aot` prewarming produces bit-for-bit identical `.aot` images across 1, 2, 4,
/// and 8 worker threads, passes `Verify::All` with 0 mismatches, and benchmarks wall-clock
/// speedup on a multi-thousand-block synthetic PE image.
#[test]
fn aot_parallel_prewarm_deterministic_and_verified() {
    use iced_x86::code_asm::*;

    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            // Synthesize a realistic 640-function PE (~1,920 basic blocks) with branches,
            // calls, literal loads, and a host-builtin IAT call so every stub branch kind,
            // link site, and literal pool relocation is exercised under parallel translation.
            const NFUNCS: usize = 2048;
            const FUNC_STRIDE: usize = 0x40;
            const TEXT_RVA: u32 = 0x1000;
            const TEXT_SIZE: u32 = 0x2_1000; // > 2048 * 0x40 = 0x2_0000 + padding
            const RDATA_RVA: u32 = 0x2_2000;
            const RDATA_SIZE: u32 = 0xA000;
            const IMG_SIZE: usize = 0x2_C000;

            let mut pe = TestMappedBuf::alloc(IMG_SIZE, 0x2_3500_0000);
            let base = pe.base();
            let base64 = base as u64;
            let buf = pe.as_slice_mut();
            let pdata_rva: u32 = RDATA_RVA + 0x100;
            init_synth_pe(
                buf,
                base64,
                TEXT_RVA,
                TEXT_RVA,
                TEXT_SIZE,
                RDATA_RVA,
                RDATA_SIZE,
                None,
                Some((pdata_rva, (NFUNCS * 12) as u32)),
            );

            // Register a plain builtin VA for IAT calls inside the synthetic functions.
            let h_va = base64 + RDATA_RVA as u64 + 0x80;
            crate::exe::register_native_va(h_va, win32_rt::msvcrt::memset as *const () as usize);
            let iat_slot = base64 + RDATA_RVA as u64;
            buf[RDATA_RVA as usize..RDATA_RVA as usize + 8].copy_from_slice(&h_va.to_le_bytes());

            let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
            let unwind_rva: u32 = RDATA_RVA + 0x7000;
            buf[unwind_rva as usize] = 0x01;

            for i in 0..NFUNCS {
                let rva = TEXT_RVA + (i * FUNC_STRIDE) as u32;
                let va = base64 + rva as u64;
                let mut code = Vec::new();
                if i % 8 == 0 {
                    // Includes an indirect IAT call to the host builtin + conditional branch.
                    code.extend_from_slice(&[0x48, 0x83, 0xEC, 0x28]); // sub rsp, 0x28
                    code.extend_from_slice(&[0x85, 0xC9]); // test ecx, ecx
                    code.extend_from_slice(&[0x74, 0x0B]); // jz +11
                    emit_call_rip_slot(&mut code, va, iat_slot); // 6 bytes
                    code.extend_from_slice(&[0x48, 0x83, 0xC4, 0x28, 0xC3]); // add rsp, 0x28; ret
                    // else branch:
                    code.extend_from_slice(&[0xB8]);
                    code.extend_from_slice(&(i as u32).to_le_bytes());
                    code.extend_from_slice(&[0x48, 0x83, 0xC4, 0x28, 0xC3]);
                } else {
                    // Conditional diamond + local arithmetic (3 basic blocks per function).
                    let mut a = CodeAssembler::new(64).unwrap();
                    let mut l_alt = a.create_label();
                    a.cmp(ecx, (i & 15) as i32).unwrap();
                    a.ja(l_alt).unwrap();
                    a.lea(eax, ptr(rcx + rdx + (i as i32))).unwrap();
                    a.imul_3(eax, eax, (i as i32) | 1).unwrap();
                    a.ret().unwrap();
                    a.set_label(&mut l_alt).unwrap();
                    a.mov(eax, edx).unwrap();
                    a.xor(eax, (i as i32) ^ 0x5A).unwrap();
                    a.ret().unwrap();
                    code = a.assemble(va).unwrap();
                }
                assert!(code.len() <= FUNC_STRIDE, "fn {i} exceeded stride");
                buf[rva as usize..rva as usize + code.len()].copy_from_slice(&code);
                let pe_off = pdata_rva as usize + i * 12;
                w32(buf, pe_off, rva);
                w32(buf, pe_off + 4, rva + FUNC_STRIDE as u32);
                w32(buf, pe_off + 8, unwind_rva);
            }

            let roots = unsafe { discover_pe_roots(base, pe.len, 0) };
            assert_eq!(roots.len(), NFUNCS);

            let key = unsafe { module_key(base, pe.len) };
            let mut pool_1 = WorkerCaches::new();

            let t_seq = std::time::Instant::now();
            let (ips_1, _) = unsafe { discover_with_threads(&mut pool_1, base, pe.len, &roots, 2, 1) };
            let img_1 = unsafe { build_image_with_threads(&mut pool_1, &ips_1, BUILD_VBASE, 1) }
                .expect("1-thread build");
            let dt_seq = t_seq.elapsed();
            let bytes_1 = encode("synth_par.dll", &key, &img_1, 0);
            assert!(ips_1.len() >= NFUNCS * 2, "expected multi-block closure, got {}", ips_1.len());
            assert!(img_1.blocks.len() >= NFUNCS * 2);
            assert!(!img_1.links.is_empty());

            let mut timings = Vec::new();
            for threads in [2usize, 4, 8] {
                let mut pool_p = WorkerCaches::new();
                let t_par = std::time::Instant::now();
                let (ips_p, _) = unsafe { discover_with_threads(&mut pool_p, base, pe.len, &roots, 2, threads) };
                let img_p = unsafe { build_image_with_threads(&mut pool_p, &ips_p, BUILD_VBASE, threads) }
                    .expect("parallel build");
                let dt_par = t_par.elapsed();
                timings.push((threads, dt_par));
                assert_eq!(ips_p, ips_1, "discovered IPs diverged at {threads} threads");
                let bytes_p = encode("synth_par.dll", &key, &img_p, 0);
                assert_eq!(
                    bytes_p, bytes_1,
                    "encoded .aot output differed between 1 thread and {threads} threads"
                );
            }

            // Verify every single block of the parallel-built image via `install_image(..., Verify::All)`.
            let (_, _, img_dec, _) = decode(&bytes_1).expect("decode parallel .aot");
            let total_blocks = img_dec.blocks.len();
            let inst = unsafe { install_image("synth_par.dll", base, pe.len, img_dec, Verify::All, true) }
                .expect("install parallel .aot");
            assert_eq!(inst.mismatches, 0, "parallel .aot had verify mismatches");
            assert_eq!(inst.verified, total_blocks, "expected all blocks verified");
            assert_eq!(inst.live, total_blocks, "expected all blocks live");

            let summary: Vec<String> = timings
                .iter()
                .map(|&(t, dt)| {
                    format!(
                        "{t}t={:.2} ms ({:.2}x)",
                        dt.as_secs_f64() * 1e3,
                        dt_seq.as_secs_f64() / dt.as_secs_f64().max(1e-9)
                    )
                })
                .collect();
            eprintln!(
                "aot parallel benchmark ({total_blocks} blocks): 1t={:.2} ms, {}",
                dt_seq.as_secs_f64() * 1e3,
                summary.join(", "),
            );

            test_uninstall();
            crate::exe::unregister_native_va(h_va);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Multi-module `.aot` prewarm + reload verification test under `PORT_AOT_VERIFY=1` semantics:
/// - Maps TWO synthetic PE32+ modules (`synth_app_v.exe` and `synth_helper_v.dll`) at
///   relocated/shifted bases (`!= ImageBase`) with PE DIR64 base relocations applied;
/// - Exercises cross-module indirect IAT calls, host-builtin IAT relocations, MSVC rva32 &
///   Clang PIC signed-32 switch jump tables, and intra-module AOT direct links;
/// - Prewarms both modules with `aot_prewarm_all_mapped`, moves host-builtin IAT slot VAs,
///   reloads both `.aot` caches with full block verification (`verify_mode() == 1`), verifies
///   0 verify mismatches and non-zero rebased relocations, and executes every switch case
///   comparing AOT output against the pure interpreter oracle;
/// - Then shifts `synth_helper_v.dll` to a SECOND relocated base address (`dll_base_2 != dll_base_1`),
///   confirms cache-key isolation on the un-prewarmed shifted base, updates the `.exe`'s
///   cross-module IAT slots, re-prewarms and reloads under full verification (0 mismatches),
///   and re-executes every switch case to confirm exact return values.
#[test]
fn aot_multi_module_prewarm_reload_verify_and_execute() {
    use iced_x86::code_asm::*;

    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let _env = TestEnvGuard::new(&[
                "PORT_AOT_DIR",
                "AW2_DLL_AOT_DIR",
                "PORT_AOT_THREADS",
                "PORT_AOT_CLOSURE",
            ]);
            let d = test_dir("multi-verify");
            std::env::set_var("PORT_AOT_DIR", &d);
            std::env::remove_var("AW2_DLL_AOT_DIR");
            std::env::set_var("PORT_AOT_THREADS", "4");
            std::env::set_var("PORT_AOT_CLOSURE", "3");

            let exe_name = "synth_app_v.exe";
            let dll_name = "synth_helper_v.dll";

            // Scratch guest buffer for host `memset` calls + 3 distinct host-builtin VAs so
            // we can move the IAT slots across reloads and exercise `rebase_block`.
            let scratch_mem = TestMappedBuf::alloc(0x4000, 0x2_3800_0000);
            let scratch_va = scratch_mem.base() as u64;
            let h_memset_1 = scratch_va + 0x1000;
            let h_memset_2 = scratch_va + 0x1020;
            let h_memset_3 = scratch_va + 0x1040;
            let memset_ptr = win32_rt::msvcrt::memset as *const () as usize;
            crate::exe::register_native_va(h_memset_1, memset_ptr);
            crate::exe::register_native_va(h_memset_2, memset_ptr);
            crate::exe::register_native_va(h_memset_3, memset_ptr);

            // Helper: build `synth_helper_v.dll` at a given shifted buffer with PE DIR64
            // relocations applied from preferred `ImageBase = 0x1_8000_0000`.
            // Exports:
            //   - 0x1000 (`compute_a(rcx)`): returns `rcx * 3 + 7`
            //   - 0x1040 (`switch_b(rcx = case, rdx = val)`): Clang PIC signed-32 switch table:
            //       0 -> val + 100
            //       1 -> val * 2 + 11
            //       2 -> reads PE-relocated 64-bit constant pointer -> returns `*ptr + val`
            //       3 -> calls host `memset(scratch, 0x2A, 16)` via IAT, returns `*(u32*)scratch + val`
            //       default -> 0xBEEF
            let build_helper_dll = |pe: &mut TestMappedBuf, host_va: u64, work_buf: u64| {
                const PREF: u64 = 0x1_8000_0000;
                let base = pe.base() as u64;
                let delta = base.wrapping_sub(PREF);
                let buf = pe.as_slice_mut();
                buf.fill(0);
                // Export dir @ 0x4000, .pdata @ 0x4200, IAT slot @ 0x4080,
                // Clang signed32 switch table @ 0x4100, PE-relocated 64-bit ptr @ 0x4180 -> 0x4190 (u64=500).
                init_synth_pe(
                    buf,
                    PREF,
                    0x1000,
                    0x1000,
                    0x3000,
                    0x4000,
                    0x3000,
                    Some((0x4000, 0x60)),
                    Some((0x4200, 24)),
                );
                let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
                let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

                // Export directory: 2 exports (0x1000, 0x1040).
                w32(buf, 0x4000 + 20, 2);
                w32(buf, 0x4000 + 28, 0x4030);
                w32(buf, 0x4030, 0x1000);
                w32(buf, 0x4034, 0x1040);

                // IAT slot @ 0x4080 -> host memset VA.
                w64(buf, 0x4080, host_va);
                // PE-relocated 64-bit pointer @ 0x4180 initially holding `PREF + 0x4190`, relocated by `delta`.
                w64(buf, 0x4180, PREF + 0x4190);
                w64(buf, 0x4190, 500);
                // Apply DIR64 base relocation to 0x4180 and update OptionalHeader.ImageBase.
                let orig = u64::from_le_bytes(buf[0x4180..0x4188].try_into().unwrap());
                w64(buf, 0x4180, orig.wrapping_add(delta));
                w64(buf, 0x58 + 24, base);

                // Export 0 @ 0x1000 (`compute_a`): lea rax, [rcx + rcx*2 + 7]; ret
                let mut a = CodeAssembler::new(64).unwrap();
                a.lea(rax, ptr(rcx + rcx * 2 + 7)).unwrap();
                a.ret().unwrap();
                let fn0 = a.assemble(base + 0x1000).unwrap();
                buf[0x1000..0x1000 + fn0.len()].copy_from_slice(&fn0);

                // Export 1 @ 0x1040 (`switch_b`): Clang PIC signed-32 switch table at 0x4100.
                let cases: [u32; 4] = [0x10C0, 0x10E0, 0x1100, 0x1140];
                let def_rva: u32 = 0x11A0;
                for (i, &rva) in cases.iter().enumerate() {
                    let rel = (rva as i32) - 0x4100i32;
                    w32(buf, 0x4100 + i * 4, rel as u32);
                }
                let mut sw = Vec::new();
                sw.extend_from_slice(&[0x83, 0xF9, 0x03]); // cmp ecx, 3
                let ja_next = 0x1040 + sw.len() as u32 + 6;
                sw.extend_from_slice(&[0x0F, 0x87]);
                sw.extend_from_slice(&((def_rva as i32) - (ja_next as i32)).to_le_bytes());
                emit_lea_rip(&mut sw, base + 0x1040, 8 /* r8 */, base + 0x4100);
                let mut a = CodeAssembler::new(64).unwrap();
                a.movsxd(rax, dword_ptr(r8 + rcx * 4)).unwrap();
                a.add(rax, r8).unwrap();
                a.jmp(rax).unwrap();
                sw.extend_from_slice(&a.assemble(base + 0x1040 + sw.len() as u64).unwrap());
                buf[0x1040..0x1040 + sw.len()].copy_from_slice(&sw);

                // Case 0 @ 0x10C0: lea rax, [rdx + 100]; ret
                let mut a = CodeAssembler::new(64).unwrap();
                a.lea(rax, ptr(rdx + 100)).unwrap();
                a.ret().unwrap();
                let b0 = a.assemble(base + 0x10C0).unwrap();
                buf[0x10C0..0x10C0 + b0.len()].copy_from_slice(&b0);

                // Case 1 @ 0x10E0: lea rax, [rdx*2 + 11]; ret
                let mut a = CodeAssembler::new(64).unwrap();
                a.lea(rax, ptr(rdx * 2 + 11)).unwrap();
                a.ret().unwrap();
                let b1 = a.assemble(base + 0x10E0).unwrap();
                buf[0x10E0..0x10E0 + b1.len()].copy_from_slice(&b1);

                // Case 2 @ 0x1100: lea r8, [rip + 0x4180]; mov r8, [r8]; mov rax, [r8]; add rax, rdx; ret
                let mut b2 = Vec::new();
                emit_lea_rip(&mut b2, base + 0x1100, 8 /* r8 */, base + 0x4180);
                let mut a = CodeAssembler::new(64).unwrap();
                a.mov(r8, qword_ptr(r8)).unwrap();
                a.mov(rax, qword_ptr(r8)).unwrap();
                a.add(rax, rdx).unwrap();
                a.ret().unwrap();
                b2.extend_from_slice(&a.assemble(base + 0x1100 + b2.len() as u64).unwrap());
                buf[0x1100..0x1100 + b2.len()].copy_from_slice(&b2);

                // Case 3 @ 0x1140: call host memset(work_buf, 0x2A, 16) via IAT @ 0x4080; return *(u8*)work_buf + rdx
                let mut b3 = Vec::new();
                let mut a = CodeAssembler::new(64).unwrap();
                a.push(rbx).unwrap();
                a.sub(rsp, 0x20).unwrap();
                a.mov(rbx, rdx).unwrap();
                a.mov(rcx, work_buf).unwrap();
                a.mov(edx, 0x2A).unwrap();
                a.mov(r8d, 16).unwrap();
                b3.extend_from_slice(&a.assemble(base + 0x1140).unwrap());
                emit_call_rip_slot(&mut b3, base + 0x1140, base + 0x4080);
                let mut a = CodeAssembler::new(64).unwrap();
                a.movzx(eax, byte_ptr(rax)).unwrap();
                a.add(rax, rbx).unwrap();
                a.add(rsp, 0x20).unwrap();
                a.pop(rbx).unwrap();
                a.ret().unwrap();
                b3.extend_from_slice(&a.assemble(base + 0x1140 + b3.len() as u64).unwrap());
                buf[0x1140..0x1140 + b3.len()].copy_from_slice(&b3);

                // Default @ 0x11A0: mov eax, 0xBEEF; ret
                let mut a = CodeAssembler::new(64).unwrap();
                a.mov(eax, 0xBEEF).unwrap();
                a.ret().unwrap();
                let bd = a.assemble(base + 0x11A0).unwrap();
                buf[0x11A0..0x11A0 + bd.len()].copy_from_slice(&bd);

                // .pdata
                w32(buf, 0x4200, 0x1000);
                w32(buf, 0x4204, 0x1030);
                w32(buf, 0x4208, 0x4300);
                w32(buf, 0x420C, 0x1040);
                w32(buf, 0x4210, 0x11E0);
                w32(buf, 0x4214, 0x4300);
                buf[0x4300] = 0x01;
            };

            // Helper: build `synth_app_v.exe` at a shifted base (from preferred `0x1_4000_0000`)
            // with PE DIR64 base relocations, MSVC rva32 switch table, cross-module IAT calls
            // to `synth_helper_v.dll`, host-builtin IAT call, and intra-module local helper call.
            // Entry @ 0x1000(rcx = outer_case, rdx = arg1, r8 = arg2):
            //   0 -> calls dll!compute_a(arg1) via IAT @ 0x4080
            //   1 -> calls dll!switch_b(arg1, arg2) via IAT @ 0x4088
            //   2 -> calls host memset(work_buf + 0x100, 0x33, 8) via IAT @ 0x4090, returns *(u8*)ptr + arg1
            //   3 -> direct call to local helper @ 0x1300(arg1) + *(u64*)*(u64*)(reloc_ptr @ 0x4180)
            //   default -> 0xDEAD_0000
            let build_app_exe = |pe: &mut TestMappedBuf,
                                 dll_base: u64,
                                 host_va: u64,
                                 work_buf: u64| {
                const PREF: u64 = 0x1_4000_0000;
                let base = pe.base() as u64;
                let delta = base.wrapping_sub(PREF);
                let buf = pe.as_slice_mut();
                buf.fill(0);
                init_synth_pe(
                    buf,
                    PREF,
                    0x1000,
                    0x1000,
                    0x3000,
                    0x4000,
                    0x3000,
                    None,
                    Some((0x4200, 24)),
                );
                let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
                let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

                // IAT slots @ 0x4080..0x4098:
                w64(buf, 0x4080, dll_base + 0x1000); // dll!compute_a
                w64(buf, 0x4088, dll_base + 0x1040); // dll!switch_b
                w64(buf, 0x4090, host_va); // host memset

                // PE-relocated 64-bit constant pointer @ 0x4180 -> 0x4190 (u64=1000).
                w64(buf, 0x4180, PREF + 0x4190);
                w64(buf, 0x4190, 1000);
                let orig = u64::from_le_bytes(buf[0x4180..0x4188].try_into().unwrap());
                w64(buf, 0x4180, orig.wrapping_add(delta));
                w64(buf, 0x58 + 24, base);

                // MSVC rva32 switch table @ 0x4100:
                let cases: [u32; 4] = [0x1080, 0x10C0, 0x1100, 0x1180];
                let def_rva: u32 = 0x1200;
                for (i, &rva) in cases.iter().enumerate() {
                    w32(buf, 0x4100 + i * 4, rva);
                }

                // Entry @ 0x1000: cmp ecx, 3; ja def; lea r10, [rip + __ImageBase]; mov eax, [r10 + rcx*4 + 0x4100]; add rax, r10; jmp rax
                let mut sw = Vec::new();
                sw.extend_from_slice(&[0x83, 0xF9, 0x03]); // cmp ecx, 3
                let ja_next = 0x1000 + sw.len() as u32 + 6;
                sw.extend_from_slice(&[0x0F, 0x87]);
                sw.extend_from_slice(&((def_rva as i32) - (ja_next as i32)).to_le_bytes());
                emit_lea_rip(&mut sw, base + 0x1000, 10 /* r10 */, base);
                let mut a = CodeAssembler::new(64).unwrap();
                a.mov(eax, dword_ptr(r10 + rcx * 4 + 0x4100)).unwrap();
                a.add(rax, r10).unwrap();
                a.jmp(rax).unwrap();
                sw.extend_from_slice(&a.assemble(base + 0x1000 + sw.len() as u64).unwrap());
                buf[0x1000..0x1000 + sw.len()].copy_from_slice(&sw);

                // Case 0 @ 0x1080: sub rsp, 0x28; mov rcx, rdx; call [iat_compute_a]; add rsp, 0x28; ret
                let mut b0 = Vec::new();
                let mut a = CodeAssembler::new(64).unwrap();
                a.sub(rsp, 0x28).unwrap();
                a.mov(rcx, rdx).unwrap();
                b0.extend_from_slice(&a.assemble(base + 0x1080).unwrap());
                emit_call_rip_slot(&mut b0, base + 0x1080, base + 0x4080);
                b0.extend_from_slice(&[0x48, 0x83, 0xC4, 0x28, 0xC3]);
                buf[0x1080..0x1080 + b0.len()].copy_from_slice(&b0);

                // Case 1 @ 0x10C0: sub rsp, 0x28; mov rcx, rdx; mov rdx, r8; call [iat_switch_b]; add rsp, 0x28; ret
                let mut b1 = Vec::new();
                let mut a = CodeAssembler::new(64).unwrap();
                a.sub(rsp, 0x28).unwrap();
                a.mov(rcx, rdx).unwrap();
                a.mov(rdx, r8).unwrap();
                b1.extend_from_slice(&a.assemble(base + 0x10C0).unwrap());
                emit_call_rip_slot(&mut b1, base + 0x10C0, base + 0x4088);
                b1.extend_from_slice(&[0x48, 0x83, 0xC4, 0x28, 0xC3]);
                buf[0x10C0..0x10C0 + b1.len()].copy_from_slice(&b1);

                // Case 2 @ 0x1100: call host memset(work_buf + 0x100, 0x33, 8) via IAT @ 0x4090
                let mut b2 = Vec::new();
                let mut a = CodeAssembler::new(64).unwrap();
                a.push(rbx).unwrap();
                a.sub(rsp, 0x20).unwrap();
                a.mov(rbx, rdx).unwrap();
                a.mov(rcx, work_buf + 0x100).unwrap();
                a.mov(edx, 0x33).unwrap();
                a.mov(r8d, 8).unwrap();
                b2.extend_from_slice(&a.assemble(base + 0x1100).unwrap());
                emit_call_rip_slot(&mut b2, base + 0x1100, base + 0x4090);
                let mut a = CodeAssembler::new(64).unwrap();
                a.movzx(eax, byte_ptr(rax)).unwrap();
                a.add(rax, rbx).unwrap();
                a.add(rsp, 0x20).unwrap();
                a.pop(rbx).unwrap();
                a.ret().unwrap();
                b2.extend_from_slice(&a.assemble(base + 0x1100 + b2.len() as u64).unwrap());
                buf[0x1100..0x1100 + b2.len()].copy_from_slice(&b2);

                // Case 3 @ 0x1180: direct call local helper @ 0x1300 + read PE-relocated ptr @ 0x4180
                let mut b3 = Vec::new();
                let mut a = CodeAssembler::new(64).unwrap();
                a.sub(rsp, 0x28).unwrap();
                a.mov(rcx, rdx).unwrap();
                a.call(base + 0x1300).unwrap();
                b3.extend_from_slice(&a.assemble(base + 0x1180).unwrap());
                emit_lea_rip(&mut b3, base + 0x1180, 9 /* r9 */, base + 0x4180);
                let mut a = CodeAssembler::new(64).unwrap();
                a.mov(r9, qword_ptr(r9)).unwrap();
                a.add(rax, qword_ptr(r9)).unwrap();
                a.add(rsp, 0x28).unwrap();
                a.ret().unwrap();
                b3.extend_from_slice(&a.assemble(base + 0x1180 + b3.len() as u64).unwrap());
                buf[0x1180..0x1180 + b3.len()].copy_from_slice(&b3);

                // Default @ 0x1200: mov eax, 0xDEAD0000; ret
                let mut a = CodeAssembler::new(64).unwrap();
                a.mov(eax, 0xDEAD_0000u32).unwrap();
                a.ret().unwrap();
                let bd = a.assemble(base + 0x1200).unwrap();
                buf[0x1200..0x1200 + bd.len()].copy_from_slice(&bd);

                // Local helper @ 0x1300: lea rax, [rcx * 4 + 5]; ret
                let mut a = CodeAssembler::new(64).unwrap();
                a.lea(rax, ptr(rcx * 4 + 5)).unwrap();
                a.ret().unwrap();
                let hl = a.assemble(base + 0x1300).unwrap();
                buf[0x1300..0x1300 + hl.len()].copy_from_slice(&hl);

                // .pdata
                w32(buf, 0x4200, 0x1000);
                w32(buf, 0x4204, 0x1240);
                w32(buf, 0x4208, 0x4300);
                w32(buf, 0x420C, 0x1300);
                w32(buf, 0x4210, 0x1320);
                w32(buf, 0x4214, 0x4300);
                buf[0x4300] = 0x01;
            };

            let run_all_cases = |exe_entry: u64, mode: u8| -> Vec<u64> {
                let inputs: [(u64, u64, u64); 8] = [
                    (0, 10, 0),    // compute_a(10) = 37
                    (1, 0, 25),    // switch_b(0, 25) = 125
                    (1, 1, 25),    // switch_b(1, 25) = 61
                    (1, 2, 25),    // switch_b(2, 25) = 525
                    (1, 3, 25),    // switch_b(3, 25) = 0x2A + 25 = 67
                    (1, 9, 25),    // switch_b(9, 25) = 0xBEEF
                    (2, 7, 0),     // exe host memset + 7 = 0x33 + 7 = 58
                    (3, 12, 0),    // local helper(12)=53 + 1000 = 1053
                ];
                jit::force(mode);
                let mut out = Vec::with_capacity(inputs.len() + 1);
                for (a0, a1, a2) in inputs {
                    let (r, _) = unsafe { crate::emu::emu_run_full(exe_entry, [a0, a1, a2, 0, 0, 0, 0, 0], [0; 4], [0; 8]) };
                    out.push(r);
                }
                let (def_r, _) = unsafe { crate::emu::emu_run_full(exe_entry, [42, 0, 0, 0, 0, 0, 0, 0], [0; 4], [0; 8]) };
                out.push(def_r);
                jit::force(0);
                out
            };

            let expected = vec![37, 125, 61, 525, 67, 0xBEEF, 58, 1053, 0xDEAD_0000];

            // --- Phase 1: Map both modules at shifted/relocated bases & prewarm ---
            let mut dll1 = TestMappedBuf::alloc(0x8000, 0x2_3900_0000);
            let mut exe1 = TestMappedBuf::alloc(0x8000, 0x2_3A00_0000);
            build_helper_dll(&mut dll1, h_memset_1, scratch_va);
            build_app_exe(&mut exe1, dll1.base() as u64, h_memset_1, scratch_va);

            // Confirm interpreter oracle matches expected values.
            assert_eq!(run_all_cases(exe1.base() as u64 + 0x1000, 2), expected);

            module_mapped(exe_name, exe1.base(), exe1.len);
            module_mapped(dll_name, dll1.base(), dll1.len);
            let reps = aot_prewarm_all_mapped(0);
            let exe_rep = reps.iter().find(|r| r.module == exe_name).expect("exe report");
            let dll_rep = reps.iter().find(|r| r.module == dll_name).expect("dll report");
            assert!(exe_rep.cache_path.as_ref().is_some_and(|p| p.is_file()));
            assert!(dll_rep.cache_path.as_ref().is_some_and(|p| p.is_file()));
            assert!(exe_rep.blocks >= 8, "expected exe roots + all 4 switch cases + default, got {}", exe_rep.blocks);
            assert!(dll_rep.blocks >= 8, "expected dll exports + all 4 switch cases + default, got {}", dll_rep.blocks);

            // Move host-builtin IAT slots in BOTH modules to `h_memset_2` before reload to exercise
            // AOT relocation rebasing (`RELOC_HOST_FN` + `RELOC_SLOT_VAL`).
            exe1.as_slice_mut()[0x4090..0x4098].copy_from_slice(&h_memset_2.to_le_bytes());
            dll1.as_slice_mut()[0x4080..0x4088].copy_from_slice(&h_memset_2.to_le_bytes());

            // Reload both modules with full `PORT_AOT_VERIFY=1` verification.
            let v0 = TEST_VERIFIED.with(|c| c.get());
            let m0 = TEST_VERIFY_MISMATCHES.with(|c| c.get());
            let r0 = TEST_REBASED.with(|c| c.get());
            TEST_AOT.with(|c| c.set(true));
            TEST_VERIFY.with(|c| c.set(Some(1)));
            activate();
            let verified1 = TEST_VERIFIED.with(|c| c.get()) - v0;
            let mismatches1 = TEST_VERIFY_MISMATCHES.with(|c| c.get()) - m0;
            let rebased1 = TEST_REBASED.with(|c| c.get()) - r0;
            assert_eq!(mismatches1, 0, "expected 0 verify mismatches on phase-1 reload");
            assert_eq!(
                verified1,
                exe_rep.blocks + dll_rep.blocks,
                "expected every block of both modules verified"
            );
            assert!(
                !jit::plaincall_enabled() || rebased1 >= 2,
                "expected host-builtin IAT relocations rebased in both modules, got {rebased1}"
            );

            // Confirm switch-case blocks in BOTH modules are live in the AOT directory.
            for rva in [0x1000u64, 0x1080, 0x10C0, 0x1100, 0x1180, 0x1200, 0x1300] {
                assert!(find(exe1.base() as u64 + rva).is_some(), "exe block {rva:#x} missing");
            }
            for rva in [0x1000u64, 0x1040, 0x10C0, 0x10E0, 0x1100, 0x1140, 0x11A0] {
                assert!(find(dll1.base() as u64 + rva).is_some(), "dll block {rva:#x} missing");
            }

            // Execute all switch cases via loaded AOT blocks and verify exact results & AOT hits.
            let installs0 = jit::test_aot_installs();
            assert_eq!(run_all_cases(exe1.base() as u64 + 0x1000, 1), expected);
            assert!(
                jit::test_aot_installs() - installs0 > 0,
                "expected loaded AOT blocks to execute"
            );

            // --- Phase 2: Shift BOTH modules to new relocated base addresses ---
            teardown_test_modules(&[exe_name, dll_name]);
            let mut dll2 = TestMappedBuf::alloc(0x8000, 0x2_3C00_0000);
            let mut exe2 = TestMappedBuf::alloc(0x8000, 0x2_3D00_0000);
            assert_ne!(dll2.base(), dll1.base());
            assert_ne!(exe2.base(), exe1.base());
            build_helper_dll(&mut dll2, h_memset_2, scratch_va);
            build_app_exe(&mut exe2, dll2.base() as u64, h_memset_2, scratch_va);

            // Cache-key safety: loading shifted bases before re-prewarming must cleanly miss
            // the base-1 `.aot` files (no stale wrong-base blocks loaded).
            let key_exe2 = unsafe { module_key(exe2.base(), exe2.len) };
            let key_dll2 = unsafe { module_key(dll2.base(), dll2.len) };
            assert!(
                unsafe { load_module(exe_name, exe2.base(), exe2.len, &key_exe2) }.is_none(),
                "shifted exe base must not reuse old-base cache"
            );
            assert!(
                unsafe { load_module(dll_name, dll2.base(), dll2.len, &key_dll2) }.is_none(),
                "shifted dll base must not reuse old-base cache"
            );

            // Cross-module base shift: rebind `exe1`'s IAT slots to `dll2` (shifted DLL base!)
            // while keeping `exe1` on its existing base-1 `.aot` cache and moving host IAT to `h_memset_3`.
            exe1.as_slice_mut()[0x4080..0x4088].copy_from_slice(&(dll2.base() as u64 + 0x1000).to_le_bytes());
            exe1.as_slice_mut()[0x4088..0x4090].copy_from_slice(&(dll2.base() as u64 + 0x1040).to_le_bytes());
            exe1.as_slice_mut()[0x4090..0x4098].copy_from_slice(&h_memset_3.to_le_bytes());

            // Prewarm shifted `dll2` (and shifted `exe2`), move host IAT slots to `h_memset_3`,
            // reload under `PORT_AOT_VERIFY=1`, verify 0 mismatches, and execute!
            module_mapped(exe_name, exe2.base(), exe2.len);
            module_mapped(dll_name, dll2.base(), dll2.len);
            let reps2 = aot_prewarm_all_mapped(0);
            let exe2_rep = reps2.iter().find(|r| r.module == exe_name).expect("exe2 report");
            let dll2_rep = reps2.iter().find(|r| r.module == dll_name).expect("dll2 report");
            assert_eq!(exe2_rep.blocks, exe_rep.blocks);
            assert_eq!(dll2_rep.blocks, dll_rep.blocks);

            exe2.as_slice_mut()[0x4090..0x4098].copy_from_slice(&h_memset_3.to_le_bytes());
            dll2.as_slice_mut()[0x4080..0x4088].copy_from_slice(&h_memset_3.to_le_bytes());

            let v1 = TEST_VERIFIED.with(|c| c.get());
            let m1 = TEST_VERIFY_MISMATCHES.with(|c| c.get());
            activate();
            assert_eq!(TEST_VERIFY_MISMATCHES.with(|c| c.get()) - m1, 0, "0 mismatches on shifted reload");
            assert_eq!(
                TEST_VERIFIED.with(|c| c.get()) - v1,
                exe2_rep.blocks + dll2_rep.blocks,
                "all shifted blocks verified"
            );

            let installs1 = jit::test_aot_installs();
            assert_eq!(run_all_cases(exe2.base() as u64 + 0x1000, 1), expected);
            assert!(jit::test_aot_installs() - installs1 > 0);
            // Also execute `exe1` calling across to shifted `dll2`!
            assert_eq!(run_all_cases(exe1.base() as u64 + 0x1000, 1), expected);

            // Clean teardown.
            TEST_VERIFY.with(|c| c.set(None));
            TEST_AOT.with(|c| c.set(false));
            teardown_test_modules(&[exe_name, dll_name]);
            crate::exe::unregister_native_va(h_memset_1);
            crate::exe::unregister_native_va(h_memset_2);
            crate::exe::unregister_native_va(h_memset_3);
            let _ = std::fs::remove_dir_all(&d);
            drop(scratch_mem);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn bg_job_and_load_skip_runtime_modified_code_regions() {
    // Use an isolated high VA far from any other test's mapped code buffers (SLACK = 16 MiB).
    let base: usize = 0x300_0000_0000;
    let size: usize = 0x10000;
    crate::emu::mem::note_code_region(base, base + size);
    assert!(crate::emu::mem::jit_overlaps(base, base + size));
    let key = AotKey { image_hash: [0x11, 0x22], image_base: base as u64, image_size: size as u64, codegen_hash: 0x33, knobs: 0 };
    assert!(bg_job("runtime_mod.exe", base, size, key, None).is_none());
    assert!(unsafe { load_module("runtime_mod.exe", base, size, &key) }.is_none());
}

/// Multi-bank AOT image test (using a small test `bank_span` = 16 KiB):
/// - Verifies multiple stub banks emit cleanly with 16-byte alignment and no block overlaps;
/// - Verifies every stub branch in every bank targets its OWN bank's stub offsets within range;
/// - Verifies current and legacy stub tables and bank directories round-trip;
/// - Verifies single- vs multi-threaded multi-bank builds are bit-for-bit deterministic;
/// - Installs the multi-bank image with `Verify::All` (0 mismatches) and executes functions
///   in every bank against the interpreter oracle.
#[test]
fn aot_multibank_chunk_assembler_roundtrip_determinism_and_exec() {
    use iced_x86::code_asm::*;

    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            const NFUNCS: usize = 160;
            const FUNC_STRIDE: usize = 0x40;
            const TEXT_RVA: u32 = 0x1000;
            const TEXT_SIZE: u32 = 0x4000;
            const RDATA_RVA: u32 = 0x5000;
            const RDATA_SIZE: u32 = 0x2000;
            const IMG_SIZE: usize = 0x8000;
            const TEST_BANK_SPAN: usize = 16 << 10; // 16 KiB per bank -> forces >= 3 banks!

            let mut pe = TestMappedBuf::alloc(IMG_SIZE, 0x2_3E00_0000);
            let base = pe.base();
            let base64 = base as u64;
            let buf = pe.as_slice_mut();
            let pdata_rva: u32 = RDATA_RVA + 0x100;
            init_synth_pe(
                buf,
                base64,
                TEXT_RVA,
                TEXT_RVA,
                TEXT_SIZE,
                RDATA_RVA,
                RDATA_SIZE,
                None,
                Some((pdata_rva, (NFUNCS * 12) as u32)),
            );

            let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
            let unwind_rva: u32 = RDATA_RVA + 0x1800;
            buf[unwind_rva as usize] = 0x01;

            for i in 0..NFUNCS {
                let rva = TEXT_RVA + (i * FUNC_STRIDE) as u32;
                let va = base64 + rva as u64;
                let mut a = CodeAssembler::new(64).unwrap();
                let mut l_alt = a.create_label();
                a.cmp(ecx, (i & 7) as i32).unwrap();
                a.ja(l_alt).unwrap();
                a.lea(eax, ptr(rcx + rdx + (i as i32))).unwrap();
                a.imul_3(eax, eax, ((i as i32) * 2) | 1).unwrap();
                a.ret().unwrap();
                a.set_label(&mut l_alt).unwrap();
                a.mov(r10d, edx).unwrap();
                a.rdtsc().unwrap();
                a.add(r10d, eax).unwrap();
                a.rdtscp().unwrap();
                a.add(eax, r10d).unwrap();
                a.add(eax, (i as i32) + 100).unwrap();
                a.ret().unwrap();
                let code = a.assemble(va).unwrap();
                assert!(code.len() <= FUNC_STRIDE);
                buf[rva as usize..rva as usize + code.len()].copy_from_slice(&code);
                let pe_off = pdata_rva as usize + i * 12;
                w32(buf, pe_off, rva);
                w32(buf, pe_off + 4, rva + FUNC_STRIDE as u32);
                w32(buf, pe_off + 8, unwind_rva);
            }

            let roots = unsafe { discover_pe_roots(base, pe.len, 0) };
            assert_eq!(roots.len(), NFUNCS);
            let mut pool1 = WorkerCaches::new();
            let (ips, _) = unsafe { discover_with_threads(&mut pool1, base, pe.len, &roots, DEFAULT_AOT_CLOSURE, 1) };

            let img_1 = unsafe {
                build_image_with_threads_and_limits(&mut pool1, &ips, BUILD_VBASE, 1, TEST_BANK_SPAN, MAX_CODE)
            }
            .expect("1-thread multi-bank build");
            assert!(
                img_1.stub_banks.len() >= 3,
                "expected >=3 stub banks at 16 KiB span, got {}",
                img_1.stub_banks.len()
            );
            assert!(img_1.valid(), "multi-bank image must pass structural validation");
            assert_eq!(img_1.stub_banks[0], 0);
            for w in img_1.stub_banks.windows(2) {
                assert!(w[1] > w[0] && w[1] % 16 == 0);
                assert!((w[1] - w[0]) as usize <= TEST_BANK_SPAN);
            }

            // Verify every block's stub branches target its OWN stub bank within `TEST_BANK_SPAN`.
            let stubs_words = (AOT_STUBS_BYTES / 4) as i64;
            let mut blocks_per_bank = vec![0usize; img_1.stub_banks.len()];
            let mut stub_branches_checked = 0usize;
            let mut timestamp_calls = vec![[false; 2]; img_1.stub_banks.len()];
            for b in &img_1.blocks {
                let bi = img_1.bank_index_of(b.code_off);
                blocks_per_bank[bi] += 1;
                let bank_off = img_1.stub_banks[bi] as i64;
                let bank_w = bank_off / 4;
                // Check hot words and cold words (up to any literal slots; scan all B/BL targeting a stub range).
                let mut check_slice = |words: &[u32], base_off: u32, count: &mut usize| {
                    let base_w = (base_off as i64) / 4;
                    for (i, &w) in words.iter().enumerate() {
                        if (w & 0x7C00_0000) == 0x1400_0000 {
                            let imm26 = ((((w & 0x03FF_FFFF) as i32) << 6) >> 6) as i64;
                            let target_w = base_w + i as i64 + imm26;
                            if target_w >= bank_w && target_w < bank_w + stubs_words {
                                let stub_w = (target_w - bank_w) as u32;
                                assert!(
                                    img_1.stubs.contains(&stub_w),
                                    "branch into bank {bi} stub region hit non-stub word {stub_w}"
                                );
                                assert!(
                                    imm26.abs() * 4 <= TEST_BANK_SPAN as i64,
                                    "stub branch exceeded bank span: {}",
                                    imm26 * 4
                                );
                                if let Some(op) = img_1.stubs[10..12].iter().position(|&s| s == stub_w) {
                                    timestamp_calls[bi][op] = true;
                                }
                                *count += 1;
                            } else {
                                // Must NEVER target a different bank's stub area!
                                for (obi, &obo) in img_1.stub_banks.iter().enumerate() {
                                    if obi != bi {
                                        let obw = (obo as i64) / 4;
                                        assert!(
                                            !(target_w >= obw && target_w < obw + stubs_words),
                                            "block in bank {bi} branched into bank {obi}'s stubs!"
                                        );
                                    }
                                }
                            }
                        }
                    }
                };
                check_slice(img_1.hot_words_of(b), b.code_off, &mut stub_branches_checked);
                check_slice(img_1.cold_words_of(b), b.cold_off, &mut stub_branches_checked);
            }
            assert!(
                blocks_per_bank.iter().all(|&c| c > 0),
                "every bank should hold blocks: {blocks_per_bank:?}"
            );
            assert!(stub_branches_checked > 0, "expected stub branches verified across banks");

            assert!(timestamp_calls.iter().filter(|&&calls| calls == [true; 2]).count() >= 2);

            // Thread count must not affect the emitted image.
            let key = unsafe { module_key(base, pe.len) };
            let bytes_1 = encode("multibank.dll", &key, &img_1, 0);
            for threads in [2usize, 4] {
                let mut pool_p = WorkerCaches::new();
                let img_p = unsafe {
                    build_image_with_threads_and_limits(&mut pool_p, &ips, BUILD_VBASE, threads, TEST_BANK_SPAN, MAX_CODE)
                }
                .expect("parallel multi-bank build");
                assert_eq!(img_p.stub_banks, img_1.stub_banks);
                assert_eq!(
                    encode("multibank.dll", &key, &img_p, 0),
                    bytes_1,
                    "multi-bank .aot differed at {threads} threads"
                );
            }

            // Preserve both timestamp entries in the current format.
            let (name_dec, key_dec, img_dec, flags_dec) = decode(&bytes_1).expect("decode multi-bank cache");
            assert_eq!(name_dec, "multibank.dll");
            assert_eq!(key_dec, key);
            assert_eq!(flags_dec, 0);
            assert_eq!(img_dec.stub_banks, img_1.stub_banks);
            assert_eq!(img_dec.blocks, img_1.blocks);
            assert_eq!(img_dec.stubs, img_1.stubs);
            assert_eq!(img_dec.code, img_1.code);

            let v6_bytes = encode_with_version("legacy_v6.dll", &key, &img_1, 0, FORMAT_VERSION_V6);
            let (_, _, v6_img, _) = decode(&v6_bytes).expect("decode legacy multi-bank header");
            assert_eq!(v6_img.stub_banks, img_1.stub_banks);
            assert_eq!(&v6_img.stubs[..10], &img_1.stubs[..10]);
            assert_eq!(&v6_img.stubs[10..], &[u32::MAX; 8]);

            let v7_bytes = encode_with_version("legacy_v7.dll", &key, &img_1, 0, FORMAT_VERSION_V7);
            let (_, _, v7_img, _) = decode(&v7_bytes).expect("decode legacy v7 header");
            assert_eq!(v7_img.stub_banks, img_1.stub_banks);
            assert_eq!(&v7_img.stubs[..12], &img_1.stubs[..12]);
            assert_eq!(&v7_img.stubs[12..], &[u32::MAX; 6]);

            let v8_bytes = encode_with_version("legacy_v8.dll", &key, &img_1, 0, FORMAT_VERSION_V8);
            let (_, _, v8_img, _) = decode(&v8_bytes).expect("decode legacy v8 header");
            assert_eq!(v8_img.stub_banks, img_1.stub_banks);
            assert_eq!(&v8_img.stubs[..16], &img_1.stubs[..16]);
            assert_eq!(&v8_img.stubs[16..], &[u32::MAX; 2]);

            let single_img = unsafe { build_image(pool1.get_one(), &ips[..4], BUILD_VBASE) }.expect("single-bank");
            let v5_bytes = encode_with_version("legacy_v5.dll", &key, &single_img, FLAG_VERIFY_PENDING, FORMAT_VERSION_V5);
            let (v5_name, v5_key, v5_img, v5_flags) = decode(&v5_bytes).expect("decode legacy v5");
            assert_eq!(v5_name, "legacy_v5.dll");
            assert_eq!(v5_key, key);
            assert_eq!(v5_flags, FLAG_VERIFY_PENDING);
            assert_eq!(v5_img.stub_banks, vec![0]);
            assert_eq!(v5_img.blocks, single_img.blocks);

            // Install the multi-bank image with Verify::All, then execute functions from Bank 0,
            // Bank 1, and the last bank comparing AOT output against the interpreter oracle!
            TEST_AOT.with(|c| c.set(true));
            let total_blocks = img_dec.blocks.len();
            let inst = unsafe { install_image("multibank.dll", base, pe.len, img_dec, Verify::All, true) }
                .expect("install multi-bank image");
            assert_eq!(inst.mismatches, 0, "multi-bank Verify::All had mismatches");
            assert_eq!(inst.verified, total_blocks);
            assert_eq!(inst.live, total_blocks);

            // Pick one function entry IP from each bank and execute both AOT and interpreter.
            let sample_funcs = [0usize, NFUNCS / 2, NFUNCS - 1];
            for fi in sample_funcs {
                let entry = base64 + TEXT_RVA as u64 + (fi * FUNC_STRIDE) as u64;
                assert!(find(entry).is_some(), "func {fi} missing from AOT dir");
                for (a0, a1) in [(2u64, 15u64), (20u64, 33u64)] {
                    jit::force(2);
                    let run = || crate::emu::with_frozen_tsc(|| unsafe {
                        crate::emu::emu_run_full(entry, [a0, a1, 0, 0, 0, 0, 0, 0], [0; 4], [0; 8])
                    });
                    let (exp, _) = run();
                    jit::force(1);
                    let (got, _) = run();
                    jit::force(0);
                    assert_eq!(got, exp, "multi-bank func {fi} mismatch for args ({a0}, {a1})");
                }
            }

            test_uninstall();
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Deep CFG closure + `.pdata`-less leaf callees (direct call & tail-jump) + TLS/CFG Load Config
/// root harvesting + switch/jump-table dispatch re-analysis & register const/sub/shl hints.
#[test]
fn aot_deep_closure_leaf_callees_tls_cfg_roots_and_jt_reanalysis() {
    use iced_x86::code_asm::*;

    let mut pe = TestMappedBuf::alloc(0xA000, 0x2_3F00_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

    // .text @ 0x1000..0x5000, .rdata @ 0x5000..0x9000, .pdata @ 0x6000 (3 entries = 36 bytes)
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x4000, 0x5000, 0x4000, None, Some((0x6000, 36)));
    let opt = 0x58;
    // DataDirectory[9]: TLS Directory @ 0x6100 (40 bytes)
    w32(buf, opt + 112 + 9 * 8, 0x6100);
    w32(buf, opt + 112 + 9 * 8 + 4, 40);
    // DataDirectory[10]: Load Config Directory @ 0x6200 (DataDirectory.Size=0x40 like link.exe, struct Size=0xC0)
    w32(buf, opt + 112 + 10 * 8, 0x6200);
    w32(buf, opt + 112 + 10 * 8 + 4, 0x40);

    // --- 1. Deep `.pdata` function @ 0x1000: 8-hop chain calling `.pdata`-less leaf @ 0x3000
    //        and tail-jumping to `.pdata`-less leaf @ 0x3100 ---
    let mut a = CodeAssembler::new(64).unwrap();
    let mut hops: Vec<CodeLabel> = (0..8).map(|_| a.create_label()).collect();
    for i in 0..8 {
        a.cmp(ecx, i as i32).unwrap();
        let lbl = hops[i];
        a.je(lbl).unwrap();
    }
    a.call(base64 + 0x3000).unwrap();
    a.jmp(base64 + 0x3100).unwrap();
    for (i, lbl) in hops.iter_mut().enumerate() {
        a.set_label(lbl).unwrap();
        a.mov(eax, (100 + i) as u32).unwrap();
        a.ret().unwrap();
    }
    let fn0 = a.assemble(base64 + 0x1000).unwrap();
    buf[0x1000..0x1000 + fn0.len()].copy_from_slice(&fn0);

    // `.pdata`-less leaf callee @ 0x3000 (calls nested `.pdata`-less leaf @ 0x3040):
    let mut a = CodeAssembler::new(64).unwrap();
    a.call(base64 + 0x3040).unwrap();
    a.add(eax, 1).unwrap();
    a.ret().unwrap();
    let leaf0 = a.assemble(base64 + 0x3000).unwrap();
    buf[0x3000..0x3000 + leaf0.len()].copy_from_slice(&leaf0);
    buf[0x3040..0x3046].copy_from_slice(&[0xB8, 7, 0, 0, 0, 0xC3]); // mov eax, 7; ret
    // `.pdata`-less tail-call leaf @ 0x3100:
    buf[0x3100..0x3106].copy_from_slice(&[0xB8, 9, 0, 0, 0, 0xC3]);

    // --- 2. Switch dispatch re-analysis @ 0x1800 ---
    //    Block 0x1800 (guard): cmp ecx, 2; lea r8, [rip + tbl_re]; jbe 0x1840; ret
    //    Block 0x1840 (dispatch): movsxd rax, [r8 + rcx*4]; add rax, r8; jmp rax
    //    We seed BOTH 0x1840 (unhinted first!) and 0x1800 to force re-analysis of 0x1840!
    let re_cases: [u32; 3] = [0x1880, 0x1890, 0x18A0];
    let tbl_re_rva: u32 = 0x5100;
    for (i, &rva) in re_cases.iter().enumerate() {
        let rel = (rva as i32) - (tbl_re_rva as i32);
        w32(buf, tbl_re_rva as usize + i * 4, rel as u32);
        buf[rva as usize..rva as usize + 6].copy_from_slice(&[0xB8, (40 + i as u8), 0, 0, 0, 0xC3]);
    }
    let mut c2 = Vec::new();
    c2.extend_from_slice(&[0x83, 0xF9, 0x02]); // cmp ecx, 2
    emit_lea_rip(&mut c2, base64 + 0x1800, 8 /* r8 */, base64 + tbl_re_rva as u64);
    let jbe_next = 0x1800 + c2.len() as u32 + 6;
    c2.extend_from_slice(&[0x0F, 0x86]); // jbe 0x1840
    c2.extend_from_slice(&((0x1840i32) - (jbe_next as i32)).to_le_bytes());
    c2.push(0xC3); // ret
    buf[0x1800..0x1800 + c2.len()].copy_from_slice(&c2);

    let mut a = CodeAssembler::new(64).unwrap();
    a.movsxd(rax, dword_ptr(r8 + rcx * 4)).unwrap();
    a.add(rax, r8).unwrap();
    a.jmp(rax).unwrap();
    let disp2 = a.assemble(base64 + 0x1840).unwrap();
    buf[0x1840..0x1840 + disp2.len()].copy_from_slice(&disp2);

    // --- 3. Switch with `sub` + const-register `cmp` + `shl rcx, 2` + `sub r8, rax` ---
    let sub_cases: [u32; 3] = [0x2080, 0x2090, 0x20A0];
    let tbl_sub_rva: u32 = 0x5200;
    for (i, &rva) in sub_cases.iter().enumerate() {
        // Positive backward distance from tbl_sub_rva: target = tbl_va - entry!
        let dist = tbl_sub_rva - rva;
        w32(buf, tbl_sub_rva as usize + i * 4, dist);
        buf[rva as usize..rva as usize + 6].copy_from_slice(&[0xB8, (50 + i as u8), 0, 0, 0, 0xC3]);
    }
    // Decoy 4th entry (must NOT be followed because `mov edx, 2; cmp ecx, edx; ja default` caps at 3).
    w32(buf, tbl_sub_rva as usize + 12, tbl_sub_rva - 0x20B0);
    buf[0x20B0..0x20B6].copy_from_slice(&[0xB8, 0xEE, 0, 0, 0, 0xC3]);
    buf[0x20C0..0x20C6].copy_from_slice(&[0xB8, 0xFF, 0, 0, 0, 0xC3]); // default

    let mut c3 = Vec::new();
    let mut a = CodeAssembler::new(64).unwrap();
    a.sub(ecx, 10).unwrap();
    a.mov(edx, 2).unwrap();
    a.cmp(ecx, edx).unwrap(); // register const cmp!
    c3.extend_from_slice(&a.assemble(base64 + 0x2000).unwrap());
    let ja_next = 0x2000 + c3.len() as u32 + 6;
    c3.extend_from_slice(&[0x0F, 0x87]); // ja 0x20C0
    c3.extend_from_slice(&((0x20C0i32) - (ja_next as i32)).to_le_bytes());
    emit_lea_rip(&mut c3, base64 + 0x2000, 8 /* r8 */, base64 + tbl_sub_rva as u64);
    let mut a = CodeAssembler::new(64).unwrap();
    a.shl(rcx, 2).unwrap(); // pre-scaled index!
    a.mov(eax, dword_ptr(r8 + rcx)).unwrap();
    a.sub(r8, rax).unwrap(); // sub_from_base!
    a.jmp(r8).unwrap();
    c3.extend_from_slice(&a.assemble(base64 + 0x2000 + c3.len() as u64).unwrap());
    buf[0x2000..0x2000 + c3.len()].copy_from_slice(&c3);

    // --- 4. TLS callbacks (0x3200, 0x3240) & CFG GuardCF/LongJump targets (0x3300, 0x3340, 0x3380) ---
    for rva in [0x3200usize, 0x3240, 0x3300, 0x3340, 0x3380] {
        buf[rva..rva + 6].copy_from_slice(&[0xB8, 1, 0, 0, 0, 0xC3]);
    }
    // TLS Directory @ 0x6100 -> callback array @ 0x6140
    w64(buf, 0x6100 + 24, base64 + 0x6140);
    w64(buf, 0x6140, base64 + 0x3200);
    w64(buf, 0x6148, base64 + 0x3240);
    w64(buf, 0x6150, 0);

    // Load Config @ 0x6200: GuardCFFunctionTable @ 0x6300 with 5-byte entries (extra=1) +
    // GuardLongJumpTargetTable @ 0x6340.
    w32(buf, 0x6200, 0xC0); // Size
    w64(buf, 0x6200 + 0x80, base64 + 0x6300);
    w64(buf, 0x6200 + 0x88, 2);
    w32(buf, 0x6200 + 0x90, 0x0000_0400 | 0x0001_0000 | (1 << 28)); // CF_TABLE | LONGJUMP | extra=1
    w64(buf, 0x6200 + 0xB0, base64 + 0x6340);
    w64(buf, 0x6200 + 0xB8, 1);
    w32(buf, 0x6300, 0x3300);
    buf[0x6304] = 0x01;
    w32(buf, 0x6305, 0x3340); // intentionally unaligned 5-byte stride!
    buf[0x6309] = 0x02;
    w32(buf, 0x6340, 0x3380);

    // .pdata entries: cover ONLY functions 0x1000..0x1400, 0x1800..0x1900, 0x2000..0x2100.
    for (i, (s, e)) in [(0x1000u32, 0x1400u32), (0x1800, 0x1900), (0x2000, 0x2100)].iter().enumerate() {
        w32(buf, 0x6000 + i * 12, *s);
        w32(buf, 0x6000 + i * 12 + 4, *e);
        w32(buf, 0x6000 + i * 12 + 8, 0x6080);
    }
    buf[0x6080] = 0x01;

    // 1. Verify `discover_pe_roots` harvests `.pdata` + TLS callbacks + CFG function/longjmp tables!
    let roots = unsafe { discover_pe_roots(base, pe.len, 0) };
    assert_eq!(
        roots,
        vec![0x1000, 0x1800, 0x2000, 0x3200, 0x3240, 0x3300, 0x3340, 0x3380],
        "expected .pdata + TLS + CFG roots"
    );

    // 2. Verify shallow depth 2 misses the deep chain's leaf callees, whereas default depth 128
    //    discovers all leaf callees (direct call, nested leaf call, and tail-jump leaf).
    let mut bc = Box::new(BlockCache::new());
    let (shallow_ips, shallow_cl) = unsafe { discover(&mut *bc, base, pe.len, &[0x1000], 2) };
    assert!(!shallow_ips.contains(&(base64 + 0x3000)), "depth 2 should not reach 8-hop leaf callee");
    assert_eq!(shallow_cl.leaf_callees, 0);

    let (deep_ips, deep_cl) = unsafe { discover(&mut *bc, base, pe.len, &[0x1000], DEFAULT_AOT_CLOSURE) };
    assert!(deep_ips.contains(&(base64 + 0x3000)), "deep closure must reach direct `.pdata`-less leaf callee");
    assert!(deep_ips.contains(&(base64 + 0x3040)), "deep closure must follow nested `.pdata`-less leaf callee");
    assert!(deep_ips.contains(&(base64 + 0x3100)), "deep closure must reach tail-jump `.pdata`-less leaf");
    assert!(deep_cl.leaf_callees >= 2, "expected >=2 leaf callees, got {}", deep_cl.leaf_callees);

    // 3. Verify switch dispatch re-analysis when `0x1840` is seeded unhinted BEFORE `0x1800`
    //    reaches it with `r8 = Const(tbl_re)` + `rcx = Index { bound: Some(3) }`!
    let (re_ips, re_cl) = unsafe { discover(&mut *bc, base, pe.len, &[0x1840, 0x1800], DEFAULT_AOT_CLOSURE) };
    assert_eq!(re_cl.jt_tables, 1, "re-analyzed switch dispatch should be discovered once");
    assert_eq!(re_cl.jt_targets, 3);
    for &rva in &re_cases {
        assert!(re_ips.contains(&(base64 + rva as u64)), "missing re-analyzed switch case {rva:#x}");
    }

    // 4. Verify `sub` + const-register `cmp` + `shl` scaled-index + `sub rBase, rOff` jump table!
    let (sub_ips, sub_cl) = unsafe { discover(&mut *bc, base, pe.len, &[0x2000], DEFAULT_AOT_CLOSURE) };
    assert_eq!(sub_cl.jt_tables, 1, "expected sub/shl/const-cmp switch table discovered");
    assert_eq!(sub_cl.jt_targets, 3);
    for &rva in &sub_cases {
        assert!(sub_ips.contains(&(base64 + rva as u64)), "missing sub/shl switch case {rva:#x}");
    }
    assert!(!sub_ips.contains(&(base64 + 0x20B0)), "out-of-bounds decoy past const-reg cmp must NOT be followed");
}

/// PE Base Relocation (`DataDirectory[5]`, `IMAGE_REL_BASED_DIR64`) vtable/function-pointer
/// root discovery, `PORT_AOT_RELOC_ROOTS=0` gating, rejection of non-code / padding / invalid
/// targets, and stripped-`.reloc` fallback scan of initialized data sections.
#[test]
fn aot_base_reloc_dir64_vtable_roots_and_stripped_fallback() {
    let _env = TestEnvGuard::new(&["PORT_AOT_RELOC_ROOTS"]);
    std::env::remove_var("PORT_AOT_RELOC_ROOTS");

    let mut pe = TestMappedBuf::alloc(0x8000, 0x2_4000_0000);
    let base = pe.base();
    let base64 = base as u64;
    let opt = 0x58usize;
    let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

    {
        let buf = pe.as_slice_mut();

        // .text @ 0x1000..0x4000, .rdata @ 0x4000..0x7000, .pdata @ 0x5000 (1 entry = 12 bytes).
        init_synth_pe(buf, base64, 0x1000, 0x1000, 0x3000, 0x4000, 0x3000, None, Some((0x5000, 12)));
        w32(buf, 0x5000, 0x1000);
        w32(buf, 0x5004, 0x1040);
        w32(buf, 0x5008, 0x5040);
        buf[0x5040] = 0x01; // UNWIND_INFO v1

        // Entry function @ 0x1000 (in .pdata).
        buf[0x1000..0x1006].copy_from_slice(&[0xB8, 1, 0, 0, 0, 0xC3]); // mov eax, 1; ret
        // `.pdata`-less leaf virtual method @ 0x1200: mov al, 1; ret
        buf[0x1200..0x1203].copy_from_slice(&[0xB0, 0x01, 0xC3]);
        // `.pdata`-less adjustor thunk @ 0x1203 (immediately after `ret`, not 16-byte aligned):
        // sub rcx, 8; ret
        buf[0x1203..0x1208].copy_from_slice(&[0x48, 0x83, 0xE9, 0x08, 0xC3]);
        // Padding / invalid targets in `.text` that must be rejected:
        buf[0x1240..0x1244].copy_from_slice(&[0xCC, 0xCC, 0xCC, 0xCC]); // int3 padding
        // 0x1260..0x1268 left zeroed (`0x00, 0x00` padding)
        buf[0x1280..0x1284].copy_from_slice(&[0x06, 0x07, 0x0E, 0x16]); // invalid 64-bit opcode (PUSH ES)
        // Additional valid 16-byte-aligned leaf @ 0x12C0 (pointed to by non-DIR64 relocs only):
        buf[0x12C0..0x12C3].copy_from_slice(&[0xB0, 0x02, 0xC3]);
        // Unaligned non-boundary code @ 0x1305 (preceded by 0x42, NOT 0xCC/0x90/0xC3):
        buf[0x1304] = 0x42;
        buf[0x1305..0x130B].copy_from_slice(&[0xB8, 3, 0, 0, 0, 0xC3]);

        // Vtable / pointer slots in `.rdata` @ 0x4100:
        w64(buf, 0x4100, base64 + 0x1200); // valid leaf
        w64(buf, 0x4108, base64 + 0x1203); // valid adjustor thunk
        w64(buf, 0x4110, base64 + 0x4800); // non-code `.rdata` pointer
        w64(buf, 0x4118, base64 + 0x1240); // `0xCC` padding
        w64(buf, 0x4120, base64 + 0x1260); // `[0x00, 0x00]` padding
        w64(buf, 0x4128, base64 + 0x1280); // invalid opcode
        w64(buf, 0x4130, base64 + 0x12C0); // valid leaf, only referenced by ABSOLUTE/HIGHLOW relocs

        // Base Relocation Directory (`DataDirectory[5]`) @ 0x6000:
        // Block 0: page_rva = 0x4000, 8 u16 entries (block_size = 24), followed by zero block (8B).
        w32(buf, opt + 112 + 5 * 8, 0x6000);
        w32(buf, opt + 112 + 5 * 8 + 4, 32);
        w32(buf, 0x6000, 0x4000); // page_rva
        w32(buf, 0x6004, 24); // block_size
        let relocs: [u16; 8] = [
            (10 << 12) | 0x100, // DIR64 -> 0x1200 (accept)
            (10 << 12) | 0x108, // DIR64 -> 0x1203 (accept)
            (10 << 12) | 0x110, // DIR64 -> .rdata (reject)
            (10 << 12) | 0x118, // DIR64 -> 0xCC (reject)
            (10 << 12) | 0x120, // DIR64 -> 0x00,0x00 (reject)
            (10 << 12) | 0x128, // DIR64 -> invalid opcode (reject)
            (0 << 12) | 0x130,  // ABSOLUTE padding -> ignore
            (3 << 12) | 0x130,  // HIGHLOW -> ignore
        ];
        for (i, &ent) in relocs.iter().enumerate() {
            w16(buf, 0x6008 + i * 2, ent);
        }
        // Trailing zero block (`block_size = 0`) at 0x6018 must terminate cleanly without looping.
    }

    let roots = unsafe { discover_pe_roots(base, pe.len, 0) };
    assert_eq!(
        roots,
        vec![0x1000, 0x1200, 0x1203],
        "expected .pdata root + DIR64 valid code targets only"
    );

    // Gating with `PORT_AOT_RELOC_ROOTS=0` disables `.reloc` root harvesting.
    std::env::set_var("PORT_AOT_RELOC_ROOTS", "0");
    let gated = unsafe { discover_pe_roots(base, pe.len, 0) };
    assert_eq!(gated, vec![0x1000], "PORT_AOT_RELOC_ROOTS=0 must disable reloc root discovery");
    std::env::remove_var("PORT_AOT_RELOC_ROOTS");

    // Stripped `.reloc` fallback: clear DataDirectory[5] and add a pointer to unaligned non-boundary
    // code (`0x1305`); fallback must recover clean entries (0x1200, 0x1203, 0x12C0) and reject 0x1305.
    {
        let buf = pe.as_slice_mut();
        w32(buf, opt + 112 + 5 * 8, 0);
        w32(buf, opt + 112 + 5 * 8 + 4, 0);
        w64(buf, 0x4138, base64 + 0x1305);
    }
    let fallback_roots = unsafe { discover_pe_roots(base, pe.len, 0) };
    assert_eq!(
        fallback_roots,
        vec![0x1000, 0x1200, 0x1203, 0x12C0],
        "stripped-.reloc fallback must find clean-boundary code pointers and reject unaligned/padding targets"
    );
}

/// `LEA reg, [rip + disp32]` discovery of `.pdata`-less leaf callbacks/methods via
/// [`EdgeKind::LeaLeaf`] (both with `jt_on = true` and `jt_on = false`), and rejection of
/// `.pdata`-covered targets, non-code sections, padding, invalid encodings, and unaligned
/// non-boundary data constants embedded in `.text`.
#[test]
fn aot_lea_rip_leaf_discovery_and_text_data_rejection() {
    let _env = TestEnvGuard::new(&["PORT_AOT_JUMPTABLES", "AW2_DLL_AOT_JUMPTABLES"]);
    std::env::remove_var("PORT_AOT_JUMPTABLES");
    std::env::remove_var("AW2_DLL_AOT_JUMPTABLES");

    let mut pe = TestMappedBuf::alloc(0x8000, 0x2_4100_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());

    // .text @ 0x1000..0x4000, .rdata @ 0x4000..0x7000, .pdata @ 0x5000 (2 entries = 24 bytes).
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x3000, 0x4000, 0x3000, None, Some((0x5000, 24)));
    for (i, (s, e)) in [(0x1000u32, 0x1100u32), (0x1200, 0x1240)].iter().enumerate() {
        w32(buf, 0x5000 + i * 12, *s);
        w32(buf, 0x5000 + i * 12 + 4, *e);
        w32(buf, 0x5000 + i * 12 + 8, 0x5080);
    }
    buf[0x5080] = 0x01;

    // 1. Valid `.pdata`-less 16-byte-aligned leaf @ 0x2000: `mov al, 1; ret`
    buf[0x2000..0x2003].copy_from_slice(&[0xB0, 0x01, 0xC3]);
    // 2. Valid `.pdata`-less leaf @ 0x2045 (not 16-byte aligned, preceded by `0xCC`): `xor eax, eax; ret`
    buf[0x2044] = 0xCC;
    buf[0x2045..0x2048].copy_from_slice(&[0x31, 0xC0, 0xC3]);
    // 3. `.pdata`-covered function @ 0x1200 (must NOT be added via LeaLeaf when seeded from 0x1000):
    buf[0x1200..0x1206].copy_from_slice(&[0xB8, 7, 0, 0, 0, 0xC3]);
    // 4. `.text` data constants that MUST be rejected:
    buf[0x2100..0x2104].copy_from_slice(&[0xCC, 0xCC, 0xCC, 0xCC]); // `0xCC` padding
    // 0x2120 left zeroed (`[0x00, 0x00]` constant)
    buf[0x2140..0x2144].copy_from_slice(&[0x06, 0x07, 0x0E, 0x16]); // invalid 64-bit opcode
    buf[0x2162] = 0x55; // non-boundary preceding byte (not 0xCC/0x90/0xC3)
    buf[0x2163..0x2166].copy_from_slice(&[0xB0, 0x01, 0xC3]); // unaligned data constant in `.text`
    // 5. `.rdata` bytes @ 0x4200 (outside `.text`):
    buf[0x4200..0x4203].copy_from_slice(&[0xB0, 0x01, 0xC3]);

    // Caller @ 0x1000 loads addresses via RIP-relative `LEA` without calling any of them.
    let mut c = Vec::new();
    emit_lea_rip(&mut c, base64 + 0x1000, 0 /* rax */, base64 + 0x2000);
    emit_lea_rip(&mut c, base64 + 0x1000, 1 /* rcx */, base64 + 0x2045);
    emit_lea_rip(&mut c, base64 + 0x1000, 2 /* rdx */, base64 + 0x1200);
    emit_lea_rip(&mut c, base64 + 0x1000, 8 /* r8  */, base64 + 0x2100);
    emit_lea_rip(&mut c, base64 + 0x1000, 9 /* r9  */, base64 + 0x2120);
    emit_lea_rip(&mut c, base64 + 0x1000, 10 /* r10 */, base64 + 0x2140);
    emit_lea_rip(&mut c, base64 + 0x1000, 11 /* r11 */, base64 + 0x2163);
    emit_lea_rip(&mut c, base64 + 0x1000, 0 /* rax */, base64 + 0x4200);
    c.push(0xC3); // ret
    buf[0x1000..0x1000 + c.len()].copy_from_slice(&c);

    let mut bc = Box::new(BlockCache::new());
    for jt_flag in ["1", "0"] {
        std::env::set_var("PORT_AOT_JUMPTABLES", jt_flag);
        let (ips, cl) = unsafe { discover(&mut *bc, base, pe.len, &[0x1000], DEFAULT_AOT_CLOSURE) };
        assert_eq!(cl.lea_leaves, 2, "jt={jt_flag}: expected exactly 2 LEA leaf functions");
        assert!(ips.contains(&(base64 + 0x2000)), "jt={jt_flag}: missing 16B-aligned LEA leaf");
        assert!(ips.contains(&(base64 + 0x2045)), "jt={jt_flag}: missing post-0xCC LEA leaf");
        for rejected in [0x1200u64, 0x2100, 0x2120, 0x2140, 0x2163, 0x4200] {
            assert!(
                !ips.contains(&(base64 + rejected)),
                "jt={jt_flag}: target {rejected:#x} must NOT be falsely discovered"
            );
        }
    }
}

#[test]
fn cached_preferred_base_reads_matching_header_only() {
    let dir = std::env::temp_dir().join(format!("port-aot-prefbase-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let primary = dir.join("primary");
    let fallback = dir.join("fallback");
    std::fs::create_dir_all(&primary).unwrap();
    std::fs::create_dir_all(&fallback).unwrap();

    let cg = codegen_hash();
    let fb_key = AotKey {
        image_hash: [1, 2],
        image_base: 0x1_4000_0000,
        image_size: 0x0487_6000,
        codegen_hash: cg,
        knobs: 0,
    };
    let fb_path = fallback.join(format!("overwatch.exe-{:016x}.aot", fb_key.id()));
    std::fs::write(&fb_path, encode("overwatch.exe", &fb_key, &Image::default(), 0)).unwrap();

    // Fallback hit when primary is empty
    assert_eq!(
        read_cached_preferred_base_in(&primary, std::slice::from_ref(&fallback), "overwatch.exe", 0x0487_6000, cg),
        Some(0x1_4000_0000)
    );
    // Wrong size or wrong codegen hash must not match
    assert_eq!(
        read_cached_preferred_base_in(&primary, std::slice::from_ref(&fallback), "overwatch.exe", 0x0400_0000, cg),
        None
    );
    assert_eq!(
        read_cached_preferred_base_in(&primary, std::slice::from_ref(&fallback), "overwatch.exe", 0x0487_6000, cg ^ 1),
        None
    );

    // Primary overrides fallback
    let pri_key = AotKey {
        image_hash: [3, 4],
        image_base: 0x1_5000_0000,
        image_size: 0x0487_6000,
        codegen_hash: cg,
        knobs: 0,
    };
    let pri_path = primary.join(format!("overwatch.exe-{:016x}.aot", pri_key.id()));
    std::fs::write(&pri_path, encode("overwatch.exe", &pri_key, &Image::default(), 0)).unwrap();
    assert_eq!(
        read_cached_preferred_base_in(&primary, std::slice::from_ref(&fallback), "overwatch.exe", 0x0487_6000, cg),
        Some(0x1_5000_0000)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Build a synthetic mapped PE32+ plugin image at `buf` (relocated to `buf.as_ptr()`) covering:
/// - Exported `run_register` (ord 1, @ 0x1000) calling:
///   - `kernel32.dll!ReadFileEx` with 5th stack arg `[rsp + 0x20]` -> `0x1200` (APC)
///   - `kernel32.dll!CreateThread` with 3rd arg `r8` -> `0x1220` (Worker)
///   - `kernel32.dll!FlsAlloc` with 1st arg `rcx` -> `0x1240` (FLS)
///   - `comctl32.dll!#410` (ordinal 410 = SetWindowSubclass) with 2nd arg `rdx` -> `0x1260` (WndProc)
/// - `.CRT$XCA` ctor pointer -> `0x1280` (CrtCtorDtor)
/// - `.pdata` `UNW_FLAG_EHANDLER` handler -> `0x12A0` (UnwindHandler) + `C_SCOPE_TABLE` JumpTarget -> `0x10B0` (EhContinuation)
/// - Load Config `GuardEHContinuationTable` -> `0x10B0` (EhContinuation)
/// - Static COM sink vtable in `.rdata` @ `0x2600` (3 methods: `0x12C0`, `0x12E0`, `0x1300`) stored into `[rcx]`
/// - Unreferenced hidden callback @ `0x1340` (NOT in exports, `.pdata`, `.reloc`, or static reg sites;
///   only discovered at runtime and replayed across base-address relocation via ImageFingerprint!)
/// - Non-executable `.rdata` sentinel @ `0x2700` (must NEVER be recorded or replayed: code vs data!)
fn fill_callback_plugin_pe(buf: &mut [u8], timestamp: u32, extra_text_byte: u8) {
    buf.fill(0);
    let base = buf.as_ptr() as u64;
    let opt_base: u64 = 0x1_8000_0000;
    let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

    w16(buf, 0, 0x5A4D);
    w32(buf, 0x3C, 0x80);
    w32(buf, 0x80, 0x0000_4550);
    w16(buf, 0x84, 0x8664);
    w16(buf, 0x86, 4); // .text, .rdata, .CRT$XCA, .reloc
    w32(buf, 0x88, timestamp); // TimeDateStamp
    w16(buf, 0x94, 240);
    w16(buf, 0x96, 0x2022);
    let opt = 0x98;
    w16(buf, opt, 0x20B);
    w32(buf, opt + 16, 0x1000);
    w64(buf, opt + 24, opt_base);
    w32(buf, opt + 32, 0x1000);
    w32(buf, opt + 36, 0x1000);
    w32(buf, opt + 56, buf.len() as u32);
    w32(buf, opt + 60, 0x400);
    w32(buf, opt + 108, 16);

    // Data directories:
    // [0] Export @ 0x2000 (0x100)
    w32(buf, opt + 112, 0x2000);
    w32(buf, opt + 116, 0x100);
    // [1] Import @ 0x2100 (0x100)
    w32(buf, opt + 112 + 8, 0x2100);
    w32(buf, opt + 112 + 12, 0x100);
    // [3] .pdata @ 0x2300 (12)
    w32(buf, opt + 112 + 3 * 8, 0x2300);
    w32(buf, opt + 112 + 3 * 8 + 4, 12);
    // [5] .reloc @ 0x3000 (16)
    w32(buf, opt + 112 + 5 * 8, 0x3000);
    w32(buf, opt + 112 + 5 * 8 + 4, 16);
    // [10] Load Config @ 0x2400 (0x140)
    w32(buf, opt + 112 + 10 * 8, 0x2400);
    w32(buf, opt + 112 + 10 * 8 + 4, 0x140);

    let sec = opt + 240;
    let put_sec = |b: &mut [u8], idx: usize, name: &[u8; 8], rva: u32, sz: u32, ch: u32| {
        let o = sec + idx * 40;
        b[o..o + 8].copy_from_slice(name);
        w32(b, o + 8, sz);
        w32(b, o + 12, rva);
        w32(b, o + 16, sz);
        w32(b, o + 20, rva);
        w32(b, o + 36, ch);
    };
    put_sec(buf, 0, b".text\0\0\0", 0x1000, 0x1000, 0x6000_0020);
    put_sec(buf, 1, b".rdata\0\0", 0x2000, 0x0800, 0x4000_0040);
    put_sec(buf, 2, b".CRT$XCA", 0x2800, 0x0200, 0x4000_0040);
    put_sec(buf, 3, b".reloc\0\0", 0x3000, 0x0200, 0x4200_0040);

    // Exports @ 0x2000: ord 1 -> run_register @ 0x1000
    w32(buf, 0x2000 + 16, 1);
    w32(buf, 0x2000 + 20, 1);
    w32(buf, 0x2000 + 24, 1);
    w32(buf, 0x2000 + 28, 0x2040);
    w32(buf, 0x2000 + 32, 0x2050);
    w32(buf, 0x2000 + 36, 0x2060);
    w32(buf, 0x2040, 0x1000);
    w32(buf, 0x2050, 0x2070);
    w16(buf, 0x2060, 0);
    buf[0x2070..0x2070 + 13].copy_from_slice(b"run_register\0");

    // Imports @ 0x2100:
    // Desc 0: kernel32.dll -> ReadFileEx (0x2200), CreateThread (0x2208), FlsAlloc (0x2210)
    // Desc 1: comctl32.dll -> #410 (0x2220)
    w32(buf, 0x2100, 0x2160);
    w32(buf, 0x2100 + 12, 0x21A0);
    w32(buf, 0x2100 + 16, 0x2200);
    w32(buf, 0x2114, 0x2180);
    w32(buf, 0x2114 + 12, 0x21B0);
    w32(buf, 0x2114 + 16, 0x2220);
    w64(buf, 0x2160, 0x21C0);
    w64(buf, 0x2168, 0x21D0);
    w64(buf, 0x2170, 0x21E4);
    w64(buf, 0x2180, (1u64 << 63) | 410); // ordinal 410 = SetWindowSubclass
    buf[0x21A0..0x21A0 + 13].copy_from_slice(b"kernel32.dll\0");
    buf[0x21B0..0x21B0 + 13].copy_from_slice(b"comctl32.dll\0");
    buf[0x21C2..0x21C2 + 11].copy_from_slice(b"ReadFileEx\0");
    buf[0x21D2..0x21D2 + 13].copy_from_slice(b"CreateThread\0");
    buf[0x21E6..0x21E6 + 9].copy_from_slice(b"FlsAlloc\0");

    // .pdata @ 0x2300: 0x1000..0x10D0 with UNW_FLAG_EHANDLER -> 0x12A0 + JumpTarget -> 0x10B0
    w32(buf, 0x2300, 0x1000);
    w32(buf, 0x2304, 0x10D0);
    w32(buf, 0x2308, 0x2320);
    buf[0x2320] = 0x01 | (1 << 3);
    w32(buf, 0x2324, 0x12A0);
    w32(buf, 0x2328, 1);
    w32(buf, 0x232C, 0x1004);
    w32(buf, 0x2330, 0x10A0);
    w32(buf, 0x2334, 1);
    w32(buf, 0x2338, 0x10B0);

    // Load Config @ 0x2400 with GuardEHContinuationTable (+0x108) @ 0x2560 (relocated VA)
    w32(buf, 0x2400, 0x140);
    w32(buf, 0x2400 + 0x90, 0x0040_0000);
    w64(buf, 0x2400 + 0x108, base + 0x2560);
    w64(buf, 0x2400 + 0x110, 1);
    w32(buf, 0x2560, 0x10B0);

    // Static COM vtable @ 0x2600 (3 methods: QI=0x12C0, AddRef=0x12E0, Release=0x1300)
    w64(buf, 0x2600, base + 0x12C0);
    w64(buf, 0x2608, base + 0x12E0);
    w64(buf, 0x2610, base + 0x1300);

    // .CRT$XCA @ 0x2800: ctor -> 0x1280
    w64(buf, 0x2800, base + 0x1280);

    // .text @ 0x1000: static registration sites + COM vtable store + DIR64 relocated imm64 @ 0x1080
    let mut c = Vec::new();
    let emit_lea_rip = |v: &mut Vec<u8>, reg_code: u8, target_rva: u32| {
        let next_rva = 0x1000u32 + v.len() as u32 + 7;
        let rex = 0x48 | ((reg_code >> 3) << 2);
        let modrm = 0x05 | ((reg_code & 7) << 3);
        let disp = (target_rva as i32 - next_rva as i32).to_le_bytes();
        v.extend_from_slice(&[rex, 0x8D, modrm, disp[0], disp[1], disp[2], disp[3]]);
    };
    let emit_call_iat = |v: &mut Vec<u8>, iat_rva: u32| {
        let next_rva = 0x1000u32 + v.len() as u32 + 6;
        let disp = (iat_rva as i32 - next_rva as i32).to_le_bytes();
        v.extend_from_slice(&[0xFF, 0x15, disp[0], disp[1], disp[2], disp[3]]);
    };
    // sub rsp, 0x38
    c.extend_from_slice(&[0x48, 0x83, 0xEC, 0x38]);
    // 1) ReadFileEx with 5th arg [rsp + 0x20] = 0x1200
    emit_lea_rip(&mut c, 0 /* rax */, 0x1200);
    c.extend_from_slice(&[0x48, 0x89, 0x44, 0x24, 0x20]); // mov [rsp+0x20], rax
    emit_call_iat(&mut c, 0x2200);
    // 2) CreateThread with r8 = 0x1220
    emit_lea_rip(&mut c, 8 /* r8 */, 0x1220);
    emit_call_iat(&mut c, 0x2208);
    // 3) FlsAlloc with rcx = 0x1240
    emit_lea_rip(&mut c, 1 /* rcx */, 0x1240);
    emit_call_iat(&mut c, 0x2210);
    // 4) comctl32!#410 (SetWindowSubclass) with rdx = 0x1260
    emit_lea_rip(&mut c, 2 /* rdx */, 0x1260);
    emit_call_iat(&mut c, 0x2220);
    // 5) Store COM vtable 0x2600 into [rcx]
    emit_lea_rip(&mut c, 0 /* rax */, 0x2600);
    c.extend_from_slice(&[0x48, 0x89, 0x01]); // mov [rcx], rax
    // add rsp, 0x38; ret
    c.extend_from_slice(&[0x48, 0x83, 0xC4, 0x38, 0xC3]);
    assert!(c.len() <= 0x80);
    buf[0x1000..0x1000 + c.len()].copy_from_slice(&c);

    // Relocated 64-bit immediate in .text @ 0x1080 (`mov rax, base + 0x2700; ret`) with a DIR64 reloc
    // at 0x1082 so `image_fingerprint` exercises DIR64 un-relocation inside `.text`!
    buf[0x1080] = 0x48;
    buf[0x1081] = 0xB8;
    w64(buf, 0x1082, base + 0x2700);
    buf[0x108A] = 0xC3;
    // .reloc block @ 0x3000: page 0x1000, size 12 (+2 pad -> 16), 1 DIR64 entry @ 0x082
    w32(buf, 0x3000, 0x1000);
    w32(buf, 0x3004, 12);
    w16(buf, 0x3008, (10 << 12) | 0x082);

    // EH continuation landing pad @ 0x10B0
    buf[0x10B0..0x10B6].copy_from_slice(&[0xB8, 0xE4, 0x00, 0x00, 0x00, 0xC3]);

    // Callback bodies:
    let put_ret_imm = |b: &mut [u8], rva: usize, imm: u8| {
        b[rva..rva + 6].copy_from_slice(&[0xB8, imm, 0x00, 0x00, 0x00, 0xC3]);
    };
    put_ret_imm(buf, 0x1200, 0x11); // APC
    put_ret_imm(buf, 0x1220, 0x22); // Worker
    put_ret_imm(buf, 0x1240, 0x33); // FLS
    put_ret_imm(buf, 0x1260, 0x44); // WndProc (SetWindowSubclass #410)
    put_ret_imm(buf, 0x1280, 0x55); // CRT ctor
    put_ret_imm(buf, 0x12A0, 0x66); // Unwind handler
    put_ret_imm(buf, 0x12C0, 0x71); // COM QI
    put_ret_imm(buf, 0x12E0, 0x72); // COM AddRef
    put_ret_imm(buf, 0x1300, 0x73); // COM Release
    // Runtime-only hidden callback @ 0x1340: returns rcx + extra_text_byte
    // mov rax, rcx; add rax, imm8; ret
    buf[0x1340..0x1348].copy_from_slice(&[0x48, 0x89, 0xC8, 0x48, 0x83, 0xC0, extra_text_byte, 0xC3]);
}

#[test]
fn callback_roots_fingerprint_relocation_replay_and_stale_invalidation() {
    use super::callbacks::{
        clear_runtime_callbacks_for_test, discover_all_callback_roots, flush_runtime_callbacks,
        image_fingerprint, load_replayed_callback_roots, record_runtime_callback, CallbackKind,
        CallbackRoot,
    };

    let dir = test_dir("cb-replay");
    let prev_aot_dir = std::env::var_os("PORT_AOT_DIR");
    let prev_aw2_dir = std::env::var_os("AW2_DLL_AOT_DIR");
    std::env::set_var("PORT_AOT_DIR", &dir);
    std::env::remove_var("AW2_DLL_AOT_DIR");
    clear_runtime_callbacks_for_test();

    // Two distinct mapped addresses simulating relocation across runs.
    let mut img1 = vec![0u8; 0x4000];
    let mut img2 = vec![0u8; 0x4000];
    let mut img_stale = vec![0u8; 0x4000];
    fill_callback_plugin_pe(&mut img1, 0x6700_0001, 7);
    fill_callback_plugin_pe(&mut img2, 0x6700_0001, 7);
    fill_callback_plugin_pe(&mut img_stale, 0x6700_0001, 9); // 1-byte code change -> stale!

    let b1 = img1.as_ptr() as usize;
    let b2 = img2.as_ptr() as usize;
    let bs = img_stale.as_ptr() as usize;
    assert_ne!(b1, b2);

    // 1. Fingerprint is relocation-invariant (even with a DIR64 reloc in `.text`) and
    //    changes immediately on any code modification (stale image invalidation).
    let fp1 = unsafe { image_fingerprint(b1, img1.len()) }.expect("fp1");
    let fp2 = unsafe { image_fingerprint(b2, img2.len()) }.expect("fp2");
    let fps = unsafe { image_fingerprint(bs, img_stale.len()) }.expect("fps");
    assert_eq!(fp1, fp2, "identical PE relocated to another base must share fingerprint");
    assert_ne!(fp1, fps, "modified PE must invalidate image fingerprint");

    // 2. Static callback discovery covers APC (ReadFileEx arg5), Worker, FLS, WndProc (#410),
    //    CRT ctor, UnwindHandler, EhContinuation (distinct context), and COM sink vtable.
    let static_roots = unsafe { discover_all_callback_roots("cb_plugin.dll", b1, img1.len()) };
    let has = |rva: u32, kind: CallbackKind| {
        static_roots.contains(&CallbackRoot { rva, kind })
    };
    assert!(has(0x1200, CallbackKind::Apc), "ReadFileEx 5th-arg stack callback: {static_roots:?}");
    assert!(has(0x1220, CallbackKind::Worker), "CreateThread callback");
    assert!(has(0x1240, CallbackKind::Fls), "FlsAlloc callback");
    assert!(has(0x1260, CallbackKind::WndProc), "SetWindowSubclass (#410) callback");
    assert!(has(0x1280, CallbackKind::CrtCtorDtor), ".CRT$XCA ctor");
    assert!(has(0x12A0, CallbackKind::UnwindHandler), ".pdata unwind handler");
    assert!(has(0x10B0, CallbackKind::EhContinuation), "EH continuation (distinct context)");
    assert!(CallbackKind::EhContinuation.is_eh_continuation());
    assert!(!CallbackKind::WndProc.is_eh_continuation());
    assert!(has(0x12C0, CallbackKind::ComSink) && has(0x12E0, CallbackKind::ComSink) && has(0x1300, CallbackKind::ComSink), "COM sink vtable");
    // Hidden callback 0x1340 is NOT yet known statically; data sentinel 0x2700 must NEVER appear.
    assert!(!static_roots.iter().any(|c| c.rva == 0x1340));
    assert!(!static_roots.iter().any(|c| c.rva == 0x2700));

    // 3. Runtime callback recording enforces guest-vs-host and code-vs-data discipline,
    //    persists only module-relative RVAs + fingerprint, and replays after relocation!
    module_mapped("cb_plugin.dll", b1, img1.len());
    // Reject null, data-section pointer, and host-native VA.
    assert!(!record_runtime_callback(0, CallbackKind::GenericCallback));
    assert!(!record_runtime_callback(b1 as u64 + 0x2700, CallbackKind::GenericCallback));
    let fake_host_va = b1 as u64 + 0x1340;
    // Registering a native VA temporarily proves host-callable pointers are rejected.
    crate::exe::register_native_va(fake_host_va, 0x1234_5678);
    assert!(!record_runtime_callback(fake_host_va, CallbackKind::GenericCallback));
    crate::exe::unregister_native_va(fake_host_va);

    // Record the real runtime-discovered hidden guest callback @ base1 + 0x1340 and flush.
    assert!(record_runtime_callback(b1 as u64 + 0x1340, CallbackKind::Timer));
    flush_runtime_callbacks();

    // Verify persisted file contains NO raw host pointers or raw base1 VA.
    let cb_file = dir.join("callbacks").join(format!("cb_plugin.dll-{}.tsv", fp1.hex()));
    let persisted = std::fs::read_to_string(&cb_file).expect("read persisted callbacks");
    assert!(persisted.contains("0x00001340\ttimer"), "expected RVA entry in:\n{persisted}");
    assert!(!persisted.contains(&format!("{b1:x}")), "must not persist raw base VA");

    // 4. Relocated image at `b2` replays `0x1340` cleanly; stale image at `bs` rejects it!
    let replayed_b2 = unsafe { load_replayed_callback_roots("cb_plugin.dll", b2, img2.len()) };
    assert!(
        replayed_b2.contains(&CallbackRoot { rva: 0x1340, kind: CallbackKind::Timer }),
        "relocated image must replay runtime-discovered callback RVA: {replayed_b2:?}"
    );
    let replayed_stale =
        unsafe { load_replayed_callback_roots("cb_plugin.dll", bs, img_stale.len()) };
    assert!(
        replayed_stale.is_empty(),
        "stale modified image must NOT replay old callback RVAs: {replayed_stale:?}"
    );

    // 5. Cold prewarm of the relocated image at `b2` includes the replayed callback `0x1340`,
    //    and activating AOT hits `b2 + 0x1340` on the VERY FIRST callback hit after relocation!
    module_mapped("cb_plugin.dll", b2, img2.len());
    let reports = aot_prewarm_all_mapped(0);
    let rep_b2 = reports.iter().rev().find(|r| r.module == "cb_plugin.dll").expect("b2 prewarm");
    assert!(rep_b2.cache_path.as_ref().is_some_and(|p| p.is_file()));

    let key_b2 = unsafe { module_key(b2, img2.len()) };
    TEST_AOT.with(|c| c.set(true));
    let loaded_ips = unsafe { load_module("cb_plugin.dll", b2, img2.len(), &key_b2) }
        .expect("load relocated prewarmed cache");
    assert!(
        loaded_ips.contains(&(b2 as u64 + 0x1340)),
        "prewarmed relocated cache must contain replayed callback block 0x1340"
    );
    assert!(
        find(b2 as u64 + 0x1340).is_some(),
        "first callback hit after relocation must hit live AOT directory directly"
    );
    let res = unsafe { crate::emu::emu_run(b2 as u64 + 0x1340, [40, 0, 0, 0, 0, 0, 0, 0]) };
    assert_eq!(res, 47, "callback(40) = 40 + 7");
    TEST_AOT.with(|c| c.set(false));

    // Clean up test env & MAPPED entries.
    if let Ok(mut m) = MAPPED.lock() {
        m.retain(|x| x.name != "cb_plugin.dll");
    }
    clear_runtime_callbacks_for_test();
    match prev_aot_dir {
        Some(v) => std::env::set_var("PORT_AOT_DIR", v),
        None => std::env::remove_var("PORT_AOT_DIR"),
    }
    match prev_aw2_dir {
        Some(v) => std::env::set_var("AW2_DLL_AOT_DIR", v),
        None => std::env::remove_var("AW2_DLL_AOT_DIR"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Regression for PR #2 review finding: `Loader::load_pe_with_opts` rewrites
/// `OptionalHeader.ImageBase` to the actual mapped base after applying DIR64 relocations.
/// `image_fingerprint` must normalize relocated executable-section immediates against the
/// mapped base (module-relative offset) so distinct mappings of the same PE produce the
/// exact same fingerprint and replay persisted callback roots, while still rejecting both
/// modified non-relocated code bytes and modified DIR64 target RVAs.
#[test]
fn image_fingerprint_dir64_normalizes_with_rewritten_optional_header_image_base() {
    use super::callbacks::{
        clear_runtime_callbacks_for_test, flush_runtime_callbacks, image_fingerprint,
        load_replayed_callback_roots, record_runtime_callback, CallbackKind, CallbackRoot,
    };

    let dir = test_dir("cb-fp-header-rewrite");
    let prev_aot_dir = std::env::var_os("PORT_AOT_DIR");
    let prev_aw2_dir = std::env::var_os("AW2_DLL_AOT_DIR");
    std::env::set_var("PORT_AOT_DIR", &dir);
    std::env::remove_var("AW2_DLL_AOT_DIR");
    clear_runtime_callbacks_for_test();

    // Helper: fill synthetic PE with a DIR64 relocation in `.text` (0x1082 -> target_rva)
    // and optionally rewrite OptionalHeader.ImageBase (opt + 24 = 0x98 + 24) to the mapped base,
    // matching `Loader::load_pe_with_opts` lines 1048-1055.
    let build_mapped = |buf: &mut [u8], extra_text_byte: u8, dir64_target_rva: u64, rewrite_opt_base: bool| {
        fill_callback_plugin_pe(buf, 0x6700_0042, extra_text_byte);
        let mapped_base = buf.as_ptr() as u64;
        // Overwrite the DIR64 relocated slot @ 0x1082 with `mapped_base + dir64_target_rva`.
        buf[0x1082..0x108A].copy_from_slice(&mapped_base.wrapping_add(dir64_target_rva).to_le_bytes());
        if rewrite_opt_base {
            let e_lfanew = u32::from_le_bytes(buf[0x3C..0x40].try_into().unwrap()) as usize;
            buf[e_lfanew + 24 + 24..e_lfanew + 24 + 32].copy_from_slice(&mapped_base.to_le_bytes());
        }
    };

    let mut img_a = vec![0u8; 0x4000];
    let mut img_b = vec![0u8; 0x4000];
    let mut img_unrewritten = vec![0u8; 0x4000];
    let mut img_stale_code = vec![0u8; 0x4000];
    let mut img_stale_reloc_target = vec![0u8; 0x4000];

    build_mapped(&mut img_a, 7, 0x2700, true);
    build_mapped(&mut img_b, 7, 0x2700, true);
    build_mapped(&mut img_unrewritten, 7, 0x2700, false);
    build_mapped(&mut img_stale_code, 9, 0x2700, true);
    build_mapped(&mut img_stale_reloc_target, 7, 0x2708, true);

    let ba = img_a.as_ptr() as usize;
    let bb = img_b.as_ptr() as usize;
    let bu = img_unrewritten.as_ptr() as usize;
    let bsc = img_stale_code.as_ptr() as usize;
    let bsr = img_stale_reloc_target.as_ptr() as usize;
    assert_ne!(ba, bb);

    // Confirm OptionalHeader.ImageBase really was rewritten to each distinct mapped base.
    let read_opt_base = |buf: &[u8]| -> u64 {
        let e_lfanew = u32::from_le_bytes(buf[0x3C..0x40].try_into().unwrap()) as usize;
        u64::from_le_bytes(buf[e_lfanew + 24 + 24..e_lfanew + 24 + 32].try_into().unwrap())
    };
    assert_eq!(read_opt_base(&img_a), ba as u64);
    assert_eq!(read_opt_base(&img_b), bb as u64);
    assert_ne!(read_opt_base(&img_a), read_opt_base(&img_b));

    let fp_a = unsafe { image_fingerprint(ba, img_a.len()) }.expect("fp_a");
    let fp_b = unsafe { image_fingerprint(bb, img_b.len()) }.expect("fp_b");
    let fp_u = unsafe { image_fingerprint(bu, img_unrewritten.len()) }.expect("fp_u");
    let fp_sc = unsafe { image_fingerprint(bsc, img_stale_code.len()) }.expect("fp_sc");
    let fp_sr = unsafe { image_fingerprint(bsr, img_stale_reloc_target.len()) }.expect("fp_sr");

    assert_eq!(
        fp_a, fp_b,
        "distinct mappings with rewritten OptionalHeader.ImageBase and DIR64 code reloc must share fingerprint"
    );
    assert_eq!(
        fp_a, fp_u,
        "rewritten and unrewritten OptionalHeader.ImageBase must normalize to the same module-relative fingerprint"
    );
    assert_ne!(fp_a, fp_sc, "non-relocated code change must invalidate fingerprint");
    assert_ne!(fp_a, fp_sr, "DIR64 relocated target RVA change must invalidate fingerprint");

    // Record runtime callback at `ba` (with rewritten OptionalHeader.ImageBase) and replay at `bb`.
    let mod_name = "cb_hdr_rewrite_test.dll";
    module_mapped(mod_name, ba, img_a.len());
    assert!(record_runtime_callback(ba as u64 + 0x1340, CallbackKind::Worker));
    flush_runtime_callbacks();

    let replayed_b = unsafe { load_replayed_callback_roots(mod_name, bb, img_b.len()) };
    assert!(
        replayed_b.contains(&CallbackRoot { rva: 0x1340, kind: CallbackKind::Worker }),
        "recorded runtime root must replay at second mapping with rewritten ImageBase: {replayed_b:?}"
    );
    assert!(
        unsafe { load_replayed_callback_roots(mod_name, bsc, img_stale_code.len()) }.is_empty(),
        "stale code bytes must reject replayed roots"
    );
    assert!(
        unsafe { load_replayed_callback_roots(mod_name, bsr, img_stale_reloc_target.len()) }.is_empty(),
        "stale DIR64 relocated target RVA must reject replayed roots"
    );

    if let Ok(mut m) = MAPPED.lock() {
        m.retain(|x| x.name != mod_name);
    }
    clear_runtime_callbacks_for_test();
    match prev_aot_dir {
        Some(v) => std::env::set_var("PORT_AOT_DIR", v),
        None => std::env::remove_var("PORT_AOT_DIR"),
    }
    match prev_aw2_dir {
        Some(v) => std::env::set_var("AW2_DLL_AOT_DIR", v),
        None => std::env::remove_var("AW2_DLL_AOT_DIR"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn closure_discovers_mid_block_resume_after_non_jit_op() {
    let mut img = vec![0u8; 0x3000];
    let base = img.as_ptr() as usize;
    let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

    w16(&mut img, 0, 0x5A4D);
    w32(&mut img, 0x3C, 0x40);
    w32(&mut img, 0x40, 0x0000_4550);
    w16(&mut img, 0x44, 0x8664);
    w16(&mut img, 0x46, 2);
    w16(&mut img, 0x54, 240);
    let opt = 0x58;
    w16(&mut img, opt, 0x20B);
    w32(&mut img, opt + 16, 0x1000);
    w64(&mut img, opt + 24, base as u64);
    w32(&mut img, opt + 56, 0x3000);
    w32(&mut img, opt + 108, 16);
    // .pdata @ 0x2000 (2 functions)
    w32(&mut img, opt + 112 + 3 * 8, 0x2000);
    w32(&mut img, opt + 112 + 3 * 8 + 4, 24);
    let sec0 = opt + 240;
    img[sec0..sec0 + 5].copy_from_slice(b".text");
    w32(&mut img, sec0 + 8, 0x1000);
    w32(&mut img, sec0 + 12, 0x1000);
    w32(&mut img, sec0 + 16, 0x1000);
    w32(&mut img, sec0 + 20, 0x1000);
    w32(&mut img, sec0 + 36, 0x6000_0020);
    let sec1 = sec0 + 40;
    img[sec1..sec1 + 6].copy_from_slice(b".rdata");
    w32(&mut img, sec1 + 8, 0x1000);
    w32(&mut img, sec1 + 12, 0x2000);
    w32(&mut img, sec1 + 16, 0x1000);
    w32(&mut img, sec1 + 20, 0x2000);
    w32(&mut img, sec1 + 36, 0x4000_0040);

    // Function 1 @ 0x1000: mov eax, 1 (5B); shld dword ptr [rax], ecx, 4 (4B: 0F A4 08 04, generic); add eax, 2 (3B); ret (1B)
    let f1: [u8; 13] = [
        0xB8, 1, 0, 0, 0, // +0x1000: mov eax, 1
        0x0F, 0xA4, 0x08, 0x04, // +0x1005: shld dword ptr [rax], ecx, 4 (generic interpreter)
        0x83, 0xC0, 0x02, // +0x1009: add eax, 2 (resume IP!)
        0xC3, // +0x100C: ret
    ];
    img[0x1000..0x1000 + f1.len()].copy_from_slice(&f1);

    // Function 2 @ 0x1040: xor ecx, ecx (2B); mov rax, fs:[rax] (4B: 64 48 8B 00, generic FS); add eax, 7 (3B); ret (1B)
    let f2: [u8; 10] = [
        0x31, 0xC9, // +0x1040: xor ecx, ecx
        0x64, 0x48, 0x8B, 0x00, // +0x1042: mov rax, fs:[rax] (generic interpreter)
        0x83, 0xC0, 0x07, // +0x1046: add eax, 7 (resume IP!)
        0xC3, // +0x1049: ret
    ];
    img[0x1040..0x1040 + f2.len()].copy_from_slice(&f2);

    w32(&mut img, 0x2000, 0x1000);
    w32(&mut img, 0x2004, 0x1020);
    w32(&mut img, 0x2008, 0x2100);
    w32(&mut img, 0x200C, 0x1040);
    w32(&mut img, 0x2010, 0x1060);
    w32(&mut img, 0x2014, 0x2100);
    img[0x2100] = 0x01;

    let mut bc = Box::new(BlockCache::new());
    let (ips, _) = unsafe { discover(&mut *bc, base, img.len(), &[0x1000, 0x1040], DEFAULT_AOT_CLOSURE) };
    assert!(
        ips.contains(&(base as u64 + 0x1009)),
        "expected post-shld-mem resume IP +0x1009 in discovered blocks: {ips:#x?}"
    );
    assert!(
        ips.contains(&(base as u64 + 0x1046)),
        "expected post-fs-mov resume IP +0x1046 in discovered blocks: {ips:#x?}"
    );
}

#[test]
fn closure_discovers_deep_intra_pdata_chain_past_128_hops() {
    let mut img = vec![0u8; 0x5000];
    let base = img.as_ptr() as usize;
    let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

    w16(&mut img, 0, 0x5A4D);
    w32(&mut img, 0x3C, 0x40);
    w32(&mut img, 0x40, 0x0000_4550);
    w16(&mut img, 0x44, 0x8664);
    w16(&mut img, 0x46, 2);
    w16(&mut img, 0x54, 240);
    let opt = 0x58;
    w16(&mut img, opt, 0x20B);
    w32(&mut img, opt + 16, 0x1000);
    w64(&mut img, opt + 24, base as u64);
    w32(&mut img, opt + 56, 0x5000);
    w32(&mut img, opt + 108, 16);
    // .pdata @ 0x4000 (2 functions: main chain + callee)
    w32(&mut img, opt + 112 + 3 * 8, 0x4000);
    w32(&mut img, opt + 112 + 3 * 8 + 4, 24);
    let sec0 = opt + 240;
    img[sec0..sec0 + 5].copy_from_slice(b".text");
    w32(&mut img, sec0 + 8, 0x3000);
    w32(&mut img, sec0 + 12, 0x1000);
    w32(&mut img, sec0 + 16, 0x3000);
    w32(&mut img, sec0 + 20, 0x1000);
    w32(&mut img, sec0 + 36, 0x6000_0020);
    let sec1 = sec0 + 40;
    img[sec1..sec1 + 6].copy_from_slice(b".rdata");
    w32(&mut img, sec1 + 8, 0x1000);
    w32(&mut img, sec1 + 12, 0x4000);
    w32(&mut img, sec1 + 16, 0x1000);
    w32(&mut img, sec1 + 20, 0x4000);
    w32(&mut img, sec1 + 36, 0x4000_0040);

    // Helper callee @ 0x3800: ret
    img[0x3800] = 0xC3;

    // 150 sequential `call 0x3800` blocks inside one `.pdata` function @ 0x1000..0x2000.
    let mut cur = 0x1000usize;
    for _ in 0..150 {
        let rel = (0x3800i32) - ((cur + 5) as i32);
        img[cur] = 0xE8;
        img[cur + 1..cur + 5].copy_from_slice(&rel.to_le_bytes());
        cur += 5;
    }
    let tail_rva = cur as u32;
    img[cur] = 0xC3; // ret at hop 150

    w32(&mut img, 0x4000, 0x1000);
    w32(&mut img, 0x4004, 0x2000);
    w32(&mut img, 0x4008, 0x4100);
    w32(&mut img, 0x400C, 0x3800);
    w32(&mut img, 0x4010, 0x3810);
    w32(&mut img, 0x4014, 0x4100);
    img[0x4100] = 0x01;

    let mut bc = Box::new(BlockCache::new());
    // Explicit shallow depth (10) still truncates cleanly.
    let (shallow, _) = unsafe { discover(&mut *bc, base, img.len(), &[0x1000], 10) };
    assert!(!shallow.contains(&(base as u64 + tail_rva as u64)));

    // Default closure depth expands the full intra-.pdata chain past 128 hops!
    let (deep, _) = unsafe { discover(&mut *bc, base, img.len(), &[0x1000], DEFAULT_AOT_CLOSURE) };
    assert!(
        deep.contains(&(base as u64 + tail_rva as u64)),
        "expected intra-.pdata block at hop 150 (+{tail_rva:#x}) to be discovered"
    );
}

#[test]
fn closure_discovers_byte_loaded_switch_jump_table() {
    let mut img = vec![0u8; 0x3000];
    let base = img.as_ptr() as usize;
    let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

    w16(&mut img, 0, 0x5A4D);
    w32(&mut img, 0x3C, 0x40);
    w32(&mut img, 0x40, 0x0000_4550);
    w16(&mut img, 0x44, 0x8664);
    w16(&mut img, 0x46, 2);
    w16(&mut img, 0x54, 240);
    let opt = 0x58;
    w16(&mut img, opt, 0x20B);
    w32(&mut img, opt + 16, 0x1000);
    w64(&mut img, opt + 24, base as u64);
    w32(&mut img, opt + 56, 0x3000);
    w32(&mut img, opt + 108, 16);
    w32(&mut img, opt + 112 + 3 * 8, 0x2000);
    w32(&mut img, opt + 112 + 3 * 8 + 4, 12);
    let sec0 = opt + 240;
    img[sec0..sec0 + 5].copy_from_slice(b".text");
    w32(&mut img, sec0 + 8, 0x1000);
    w32(&mut img, sec0 + 12, 0x1000);
    w32(&mut img, sec0 + 16, 0x1000);
    w32(&mut img, sec0 + 20, 0x1000);
    w32(&mut img, sec0 + 36, 0x6000_0020);
    let sec1 = sec0 + 40;
    img[sec1..sec1 + 6].copy_from_slice(b".rdata");
    w32(&mut img, sec1 + 8, 0x1000);
    w32(&mut img, sec1 + 12, 0x2000);
    w32(&mut img, sec1 + 16, 0x1000);
    w32(&mut img, sec1 + 20, 0x2000);
    w32(&mut img, sec1 + 36, 0x4000_0040);

    // 4-entry RVA32 jump table @ 0x2200 pointing to cases @ 0x1100, 0x1110, 0x1120, 0x1130.
    let cases = [0x1100u32, 0x1110, 0x1120, 0x1130];
    for (i, &c) in cases.iter().enumerate() {
        w32(&mut img, 0x2200 + i * 4, c);
        img[c as usize..c as usize + 6].copy_from_slice(&[0xB8, i as u8, 0, 0, 0, 0xC3]);
    }

    // Dispatch @ 0x1000 (NO prior `cmp` bound; relies on `movzx eax, byte ptr [rsi]`):
    //   lea r9, [rip - 0x1007]              ; r9 = image base
    //   movzx eax, byte ptr [rsi]           ; 0F B6 06
    //   mov eax, dword ptr [r9 + rax*4 + 0x2200] ; 41 8B 84 81 00 22 00 00
    //   add rax, r9                         ; 4C 01 C8
    //   jmp rax                             ; FF E0
    let mut code = Vec::new();
    let lea_disp: i32 = -0x1007;
    code.extend_from_slice(&[0x4C, 0x8D, 0x0D]);
    code.extend_from_slice(&lea_disp.to_le_bytes());
    code.extend_from_slice(&[0x0F, 0xB6, 0x06]);
    code.extend_from_slice(&[0x41, 0x8B, 0x84, 0x81, 0x00, 0x22, 0x00, 0x00]);
    code.extend_from_slice(&[0x4C, 0x01, 0xC8]);
    code.extend_from_slice(&[0xFF, 0xE0]);
    img[0x1000..0x1000 + code.len()].copy_from_slice(&code);

    // .pdata: 0x1000..0x1200
    w32(&mut img, 0x2000, 0x1000);
    w32(&mut img, 0x2004, 0x1200);
    w32(&mut img, 0x2008, 0x2100);
    img[0x2100] = 0x01;

    let mut bc = Box::new(BlockCache::new());
    let (ips, cl) = unsafe { discover(&mut *bc, base, img.len(), &[0x1000], DEFAULT_AOT_CLOSURE) };
    assert_eq!(cl.jt_tables, 1, "expected byte-loaded jump table resolved");
    for c in cases {
        assert!(
            ips.contains(&(base as u64 + c as u64)),
            "missing byte-loaded switch case +{c:#x} in {ips:#x?}"
        );
    }
}

#[test]
fn closure_discovers_rva32_jump_table_across_zero_holes() {
    let mut img = vec![0u8; 0x3000];
    let base = img.as_ptr() as usize;
    let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

    w16(&mut img, 0, 0x5A4D);
    w32(&mut img, 0x3C, 0x40);
    w32(&mut img, 0x40, 0x0000_4550);
    w16(&mut img, 0x44, 0x8664);
    w16(&mut img, 0x46, 2);
    w16(&mut img, 0x54, 240);
    let opt = 0x58;
    w16(&mut img, opt, 0x20B);
    w32(&mut img, opt + 16, 0x1000);
    w64(&mut img, opt + 24, base as u64);
    w32(&mut img, opt + 56, 0x3000);
    w32(&mut img, opt + 108, 16);
    w32(&mut img, opt + 112 + 3 * 8, 0x2000);
    w32(&mut img, opt + 112 + 3 * 8 + 4, 12);
    let sec0 = opt + 240;
    img[sec0..sec0 + 5].copy_from_slice(b".text");
    w32(&mut img, sec0 + 8, 0x1000);
    w32(&mut img, sec0 + 12, 0x1000);
    w32(&mut img, sec0 + 16, 0x1000);
    w32(&mut img, sec0 + 20, 0x1000);
    w32(&mut img, sec0 + 36, 0x6000_0020);
    let sec1 = sec0 + 40;
    img[sec1..sec1 + 6].copy_from_slice(b".rdata");
    w32(&mut img, sec1 + 8, 0x1000);
    w32(&mut img, sec1 + 12, 0x2000);
    w32(&mut img, sec1 + 16, 0x1000);
    w32(&mut img, sec1 + 20, 0x2000);
    w32(&mut img, sec1 + 36, 0x4000_0040);

    // RVA32 jump table with 0x0 (`__assume(0)`) holes (1 and 3 consecutive),
    // terminated by 0xcccccccc before an unrelated trailing entry.
    let entries = [0x1100u32, 0x1110, 0, 0x1120, 0, 0, 0, 0x1130, 0xcccc_cccc, 0x1140];
    for (i, &e) in entries.iter().enumerate() {
        w32(&mut img, 0x2200 + i * 4, e);
        if (0x1100..=0x1140).contains(&e) {
            img[e as usize..e as usize + 6].copy_from_slice(&[0xB8, i as u8, 0, 0, 0, 0xC3]);
        }
    }

    let mut code = Vec::new();
    code.extend_from_slice(&[0x4C, 0x8D, 0x0D]);
    code.extend_from_slice(&(-0x1007i32).to_le_bytes());
    code.extend_from_slice(&[0x0F, 0xB6, 0x06]);
    code.extend_from_slice(&[0x41, 0x8B, 0x84, 0x81, 0x00, 0x22, 0x00, 0x00]);
    code.extend_from_slice(&[0x4C, 0x01, 0xC8]);
    code.extend_from_slice(&[0xFF, 0xE0]);
    img[0x1000..0x1000 + code.len()].copy_from_slice(&code);

    w32(&mut img, 0x2000, 0x1000);
    w32(&mut img, 0x2004, 0x1200);
    w32(&mut img, 0x2008, 0x2100);
    img[0x2100] = 0x01;

    let mut bc = Box::new(BlockCache::new());
    let (ips, cl) = unsafe { discover(&mut *bc, base, img.len(), &[0x1000], DEFAULT_AOT_CLOSURE) };
    assert_eq!(cl.jt_tables, 1);
    for c in [0x1100u32, 0x1110, 0x1120, 0x1130] {
        assert!(
            ips.contains(&(base as u64 + c as u64)),
            "missing RVA32 case +{c:#x} after zero hole in {ips:#x?}"
        );
    }
    assert!(
        !ips.contains(&(base as u64 + 0x1140)),
        "expected 0xcccccccc sentinel to stop RVA32 scan"
    );
}

#[test]
fn runtime_callback_replay_triggers_bg_rebuild() {
    use super::callbacks::clear_runtime_callbacks_for_test;
    let dir = std::env::temp_dir().join(format!("port_aot_cb_bg_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let prev_aot_dir = std::env::var_os("PORT_AOT_DIR");
    let prev_aw2_dir = std::env::var_os("AW2_DLL_AOT_DIR");
    std::env::set_var("PORT_AOT_DIR", &dir);
    std::env::remove_var("AW2_DLL_AOT_DIR");
    clear_runtime_callbacks_for_test();

    let mut img = vec![0u8; 0x3000];
    let base = img.as_ptr() as usize;
    let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());
    w16(&mut img, 0, 0x5A4D);
    w32(&mut img, 0x3C, 0x40);
    w32(&mut img, 0x40, 0x0000_4550);
    w16(&mut img, 0x44, 0x8664);
    w16(&mut img, 0x46, 1);
    w16(&mut img, 0x54, 240);
    let opt = 0x58;
    w16(&mut img, opt, 0x20B);
    w32(&mut img, opt + 16, 0x1000);
    w64(&mut img, opt + 24, base as u64);
    w32(&mut img, opt + 56, 0x3000);
    w32(&mut img, opt + 108, 16);
    let sec0 = opt + 240;
    img[sec0..sec0 + 5].copy_from_slice(b".text");
    w32(&mut img, sec0 + 8, 0x1000);
    w32(&mut img, sec0 + 12, 0x1000);
    w32(&mut img, sec0 + 16, 0x1000);
    w32(&mut img, sec0 + 20, 0x1000);
    w32(&mut img, sec0 + 36, 0x6000_0020);

    // Entry @ 0x1000 and opaque indirect target @ 0x1200 (not referenced statically).
    img[0x1000..0x1006].copy_from_slice(&[0xB8, 1, 0, 0, 0, 0xC3]);
    img[0x1200..0x1206].copy_from_slice(&[0xB8, 2, 0, 0, 0, 0xC3]);

    let mod_name = "cb_bg_rebuild_test.dll";
    module_mapped(mod_name, base, img.len());
    let key = unsafe { module_key(base, img.len()) };

    // Before recording any runtime callback or profile, bg_job has nothing to build.
    assert!(bg_job(mod_name, base, img.len(), key, Some(&[base as u64 + 0x1000])).is_none());

    // Record runtime callback @ +0x1200 and flush; bg_job must now schedule a rebuild because
    // the loaded cache only has +0x1000 (100% of replayed roots missing).
    assert!(record_runtime_callback(base as u64 + 0x1200, CallbackKind::GenericCallback));
    flush_runtime_callbacks();
    let job = bg_job(mod_name, base, img.len(), key, Some(&[base as u64 + 0x1000]));
    assert!(job.is_some(), "expected bg_job to schedule rebuild for missing replayed callback");

    if let Ok(mut m) = MAPPED.lock() {
        m.retain(|x| x.name != mod_name);
    }
    clear_runtime_callbacks_for_test();
    match prev_aot_dir {
        Some(v) => std::env::set_var("PORT_AOT_DIR", v),
        None => std::env::remove_var("PORT_AOT_DIR"),
    }
    match prev_aw2_dir {
        Some(v) => std::env::set_var("AW2_DLL_AOT_DIR", v),
        None => std::env::remove_var("AW2_DLL_AOT_DIR"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A large `.pdata` function whose intra-function CFG extends past `DEFAULT_AOT_CLOSURE`
/// (128 hops) must still admit direct calls, tail-jumps, and `LEA` references to `.pdata`-less
/// leaf helpers AND expand the multi-block CFG inside those leaves, while keeping `.pdata`-less
/// chains strictly bounded by `DEFAULT_AOT_CLOSURE`.
#[test]
fn aot_deep_pdata_function_discovers_leaf_callees_past_default_depth() {
    use iced_x86::code_asm::*;

    let mut pe = TestMappedBuf::alloc(0xA000, 0x2_3F10_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());

    // .text @ 0x1000..0x7000, .rdata @ 0x7000..0x9000, .pdata @ 0x8000 (1 entry = 12 bytes)
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x6000, 0x7000, 0x2000, None, Some((0x8000, 12)));

    // 140-hop chain (> DEFAULT_AOT_CLOSURE = 128) ending in:
    //   lea rax, [rip + 0x4200]
    //   call 0x4000
    //   jmp 0x4100
    let mut a = CodeAssembler::new(64).unwrap();
    let mut exit_lbl = a.create_label();
    for i in 0..140 {
        a.cmp(ecx, i as i32).unwrap();
        a.je(exit_lbl).unwrap();
    }
    a.jmp(base64 + 0x3E00).unwrap();
    a.set_label(&mut exit_lbl).unwrap();
    a.xor(eax, eax).unwrap();
    a.ret().unwrap();
    let fn0 = a.assemble(base64 + 0x1000).unwrap();
    assert!(0x1000 + fn0.len() < 0x3E00);
    buf[0x1000..0x1000 + fn0.len()].copy_from_slice(&fn0);

    // Tail of the same `.pdata` function at 0x3E00 (>140 hops from entry).
    let mut tail = Vec::new();
    emit_lea_rip(&mut tail, base64 + 0x3E00, 0 /* rax */, base64 + 0x4200);
    let mut a = CodeAssembler::new(64).unwrap();
    a.call(base64 + 0x4000).unwrap();
    a.jmp(base64 + 0x4100).unwrap();
    tail.extend_from_slice(&a.assemble(base64 + 0x3E00 + tail.len() as u64).unwrap());
    let fn0_end = 0x3E00 + tail.len();
    assert!(fn0_end < 0x3F00);
    buf[0x3E00..fn0_end].copy_from_slice(&tail);

    // .pdata entry covering [0x1000, fn0_end)
    w32(buf, 0x8000, 0x1000);
    w32(buf, 0x8004, fn0_end as u32);
    w32(buf, 0x8008, 0);

    // Multi-block `.pdata`-less leaf helper at 0x4000 (direct call): branches to 0x4020 -> 0x4040.
    let mut a = CodeAssembler::new(64).unwrap();
    a.test(ecx, ecx).unwrap();
    a.je(base64 + 0x4020).unwrap();
    a.mov(eax, 0x11).unwrap();
    a.ret().unwrap();
    let b = a.assemble(base64 + 0x4000).unwrap();
    buf[0x4000..0x4000 + b.len()].copy_from_slice(&b);

    let mut a = CodeAssembler::new(64).unwrap();
    a.cmp(edx, 1).unwrap();
    a.jne(base64 + 0x4040).unwrap();
    a.mov(eax, 0x12).unwrap();
    a.ret().unwrap();
    let b = a.assemble(base64 + 0x4020).unwrap();
    buf[0x4020..0x4020 + b.len()].copy_from_slice(&b);
    buf[0x4040..0x4046].copy_from_slice(&[0xB8, 0x13, 0, 0, 0, 0xC3]);

    // Multi-block `.pdata`-less leaf helper at 0x4100 (tail jump): branches to 0x4120.
    let mut a = CodeAssembler::new(64).unwrap();
    a.test(ecx, ecx).unwrap();
    a.jne(base64 + 0x4120).unwrap();
    a.mov(eax, 0x22).unwrap();
    a.ret().unwrap();
    let b = a.assemble(base64 + 0x4100).unwrap();
    buf[0x4100..0x4100 + b.len()].copy_from_slice(&b);
    buf[0x4120..0x4126].copy_from_slice(&[0xB8, 0x23, 0, 0, 0, 0xC3]);

    // Multi-block `.pdata`-less leaf helper at 0x4200 (LEA reference): branches to 0x4220.
    let mut a = CodeAssembler::new(64).unwrap();
    a.test(ecx, ecx).unwrap();
    a.je(base64 + 0x4220).unwrap();
    a.mov(eax, 0x33).unwrap();
    a.ret().unwrap();
    let b = a.assemble(base64 + 0x4200).unwrap();
    buf[0x4200..0x4200 + b.len()].copy_from_slice(&b);
    buf[0x4220..0x4226].copy_from_slice(&[0xB8, 0x34, 0, 0, 0, 0xC3]);

    // Long `.pdata`-less chain starting at 0x4800 with 135 hops (> DEFAULT_AOT_CLOSURE = 128),
    // ending at a sentinel block 0x6F00 that must NOT be reached because `.pdata`-less chains
    // remain bounded by `DEFAULT_AOT_CLOSURE`.
    let mut a = CodeAssembler::new(64).unwrap();
    let mut chain_exit = a.create_label();
    for i in 0..135 {
        a.cmp(ecx, i as i32).unwrap();
        a.je(chain_exit).unwrap();
    }
    a.jmp(base64 + 0x6F00).unwrap();
    a.set_label(&mut chain_exit).unwrap();
    a.ret().unwrap();
    let chain = a.assemble(base64 + 0x4800).unwrap();
    assert!(0x4800 + chain.len() < 0x6E00);
    buf[0x4800..0x4800 + chain.len()].copy_from_slice(&chain);
    buf[0x6F00..0x6F06].copy_from_slice(&[0xB8, 0x99, 0, 0, 0, 0xC3]);

    let mut bc = Box::new(BlockCache::new());
    let (ips, closure) = unsafe {
        discover(&mut *bc, base, pe.len, &[0x1000, 0x4800], DEFAULT_AOT_CLOSURE)
    };
    for (rva, label) in [
        (0x4000, "direct-called .pdata-less leaf entry"),
        (0x4020, "direct-called .pdata-less leaf branch block 1"),
        (0x4040, "direct-called .pdata-less leaf branch block 2"),
        (0x4100, "tail-jumped .pdata-less leaf entry"),
        (0x4120, "tail-jumped .pdata-less leaf branch block"),
        (0x4200, "LEA-referenced .pdata-less leaf entry"),
        (0x4220, "LEA-referenced .pdata-less leaf branch block"),
    ] {
        assert!(
            ips.contains(&(base64 + rva)),
            "deep .pdata function (>128 hops) must discover {label} (rva={rva:#x})"
        );
    }
    assert!(
        !ips.contains(&(base64 + 0x6F00)),
        ".pdata`-less chain >128 hops must remain bounded by DEFAULT_AOT_CLOSURE"
    );
    assert!(
        closure.leaf_callees >= 2,
        "expected >=2 leaf callees, got {}",
        closure.leaf_callees
    );
    assert!(
        closure.lea_leaves >= 1,
        "expected >=1 LEA leaf, got {}",
        closure.lea_leaves
    );
}

/// A `.pdata`-less block first reached at the `DEFAULT_AOT_CLOSURE` hop boundary (truncated)
/// must still be expanded if a deep `.pdata` caller later enters it with a fresh leaf hop budget.
#[test]
fn aot_truncated_leaf_expands_when_called_from_deep_pdata() {
    use iced_x86::code_asm::*;

    let mut pe = TestMappedBuf::alloc(0xA000, 0x2_3F11_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());

    // .text @ 0x1000..0x7000, .rdata @ 0x7000..0x9000, .pdata @ 0x8000 (1 entry = 12 bytes)
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x6000, 0x7000, 0x2000, None, Some((0x8000, 12)));

    // 140-hop `.pdata` function calling 0x6A00 at hop 140.
    let mut a = CodeAssembler::new(64).unwrap();
    let mut exit_lbl = a.create_label();
    for i in 0..140 {
        a.cmp(ecx, i as i32).unwrap();
        a.je(exit_lbl).unwrap();
    }
    a.call(base64 + 0x6A00).unwrap();
    a.set_label(&mut exit_lbl).unwrap();
    a.ret().unwrap();
    let fn0 = a.assemble(base64 + 0x1000).unwrap();
    assert!(0x1000 + fn0.len() < 0x3800);
    buf[0x1000..0x1000 + fn0.len()].copy_from_slice(&fn0);
    w32(buf, 0x8000, 0x1000);
    w32(buf, 0x8004, 0x1000 + fn0.len() as u32);
    w32(buf, 0x8008, 0);

    // 128-hop `.pdata`-less chain starting at 0x3800 that lands on 0x6A00 at hop 128
    // (exactly `DEFAULT_AOT_CLOSURE`, where expansion is truncated).
    let mut a = CodeAssembler::new(64).unwrap();
    let mut chain_exit = a.create_label();
    for i in 0..127 {
        a.cmp(ecx, i as i32).unwrap();
        a.je(chain_exit).unwrap();
    }
    a.jmp(base64 + 0x6A00).unwrap();
    a.set_label(&mut chain_exit).unwrap();
    a.ret().unwrap();
    let chain = a.assemble(base64 + 0x3800).unwrap();
    assert!(0x3800 + chain.len() < 0x6A00);
    buf[0x3800..0x3800 + chain.len()].copy_from_slice(&chain);

    // Leaf at 0x6A00 branches to 0x6A40.
    let mut a = CodeAssembler::new(64).unwrap();
    a.test(ecx, ecx).unwrap();
    a.je(base64 + 0x6A40).unwrap();
    a.mov(eax, 1).unwrap();
    a.ret().unwrap();
    let b = a.assemble(base64 + 0x6A00).unwrap();
    buf[0x6A00..0x6A00 + b.len()].copy_from_slice(&b);
    buf[0x6A40..0x6A46].copy_from_slice(&[0xB8, 0x02, 0, 0, 0, 0xC3]);

    let mut bc = Box::new(BlockCache::new());
    let (ips, _) = unsafe {
        discover(&mut *bc, base, pe.len, &[0x1000, 0x3800], DEFAULT_AOT_CLOSURE)
    };
    assert!(ips.contains(&(base64 + 0x6A00)), "shared leaf entry must be discovered");
    assert!(
        ips.contains(&(base64 + 0x6A40)),
        "leaf truncated at depth=128 must still expand when called by a deep .pdata function"
    );
}

/// Far-branch islands (`ldr x16, .+8; br x16; .quad dst`) must chain both direct `b` tail jumps
/// and `bl` calls (preserving `x30` / RAS return landing pads), deduplicate repeated targets,
/// and match interpreter execution cleanly.
#[test]
fn aot_far_branch_island_chains_b_and_bl_preserving_ras() {
    use iced_x86::code_asm::*;
    use std::sync::atomic::Ordering;

    struct ResetFar;
    impl Drop for ResetFar {
        fn drop(&mut self) {
            super::runtime::TEST_FORCE_FAR_LINK.store(false, Ordering::Relaxed);
            super::runtime::test_uninstall();
        }
    }

    let mut code = TestMappedBuf::alloc(0x4000, 0x2_3F20_0000);
    let base = code.base() as u64;
    let buf = code.as_slice_mut();

    let fn_entry = base + 0x100;
    let fn_callee = base + 0x200;
    let fn_tail = base + 0x300;
    let fn_mid = base + 0x180;

    // entry: xor eax, eax; call callee; add eax, 100; jmp tail (and a second call to callee to test dedup)
    let mut a = CodeAssembler::new(64).unwrap();
    a.mov(eax, ecx).unwrap();
    a.call(fn_callee).unwrap();
    a.call(fn_callee).unwrap();
    a.jmp(fn_mid).unwrap();
    let b_entry = a.assemble(fn_entry).unwrap();
    buf[0x100..0x100 + b_entry.len()].copy_from_slice(&b_entry);

    let mut a = CodeAssembler::new(64).unwrap();
    a.add(eax, 100).unwrap();
    a.jmp(fn_tail).unwrap();
    let b_mid = a.assemble(fn_mid).unwrap();
    buf[0x180..0x180 + b_mid.len()].copy_from_slice(&b_mid);

    let mut a = CodeAssembler::new(64).unwrap();
    a.add(eax, 7).unwrap();
    a.ret().unwrap();
    let b_callee = a.assemble(fn_callee).unwrap();
    buf[0x200..0x200 + b_callee.len()].copy_from_slice(&b_callee);

    let mut a = CodeAssembler::new(64).unwrap();
    a.imul_2(eax, eax).unwrap();
    a.ret().unwrap();
    let b_tail = a.assemble(fn_tail).unwrap();
    buf[0x300..0x300 + b_tail.len()].copy_from_slice(&b_tail);

    let call1 = fn_entry + 7; // after first `call fn_callee`
    let call2 = fn_entry + 12; // after second `call fn_callee`
    let ips = [fn_entry, call1, call2, fn_mid, fn_callee, fn_tail];

    let _reset = ResetFar;
    super::runtime::TEST_FORCE_FAR_LINK.store(true, Ordering::Relaxed);
    let (live, _, links) = unsafe { super::runtime::test_install(&ips, || {}) };
    assert!(live >= 4 && links >= 3, "expected live blocks and links, got live={live} links={links}");

    // Run through the installed AOT far-branch islands and compare with exact arithmetic:
    // ((5 + 7 + 7) + 100)^2 = 119^2 = 14161.
    crate::emu::jit::force(1);
    let got = unsafe { crate::emu::call_va8(fn_entry, 5, 0, 0, 0, 0, 0, 0, 0) };
    crate::emu::jit::force(0);
    assert_eq!(got, 119 * 119);
}

#[inline]
fn w16(buf: &mut [u8], o: usize, v: u16) {
    buf[o..o + 2].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn w32(buf: &mut [u8], o: usize, v: u32) {
    buf[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

/// `bg_build` must take the union of static PE roots + replayed callbacks + profile roots so a
/// tiny runtime profile never clobbers a full static `.aot` cache image.
#[test]
fn bg_build_unions_static_callback_and_profile_roots_without_clobbering() {
    use super::bg::{bg_build, BgJob};
    use super::format::{cache_file, decode, module_key, profile_file};

    let dir = test_dir("bg-union");
    let prev_aot_dir = std::env::var_os("PORT_AOT_DIR");
    let prev_aw2_dir = std::env::var_os("AW2_DLL_AOT_DIR");
    std::env::set_var("PORT_AOT_DIR", &dir);
    std::env::remove_var("AW2_DLL_AOT_DIR");

    let mut pe = TestMappedBuf::alloc(0x4000, 0x2_3F30_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x1000, 0x2000, 0x1000, None, Some((0x2000, 24)));
    // Two static .pdata functions at 0x1000 and 0x1100, plus one runtime-only block at 0x1200.
    buf[0x1000..0x1006].copy_from_slice(&[0xB8, 0x01, 0, 0, 0, 0xC3]);
    buf[0x1100..0x1106].copy_from_slice(&[0xB8, 0x02, 0, 0, 0, 0xC3]);
    buf[0x1200..0x1206].copy_from_slice(&[0xB8, 0x03, 0, 0, 0, 0xC3]);
    w32(buf, 0x2000, 0x1000);
    w32(buf, 0x2004, 0x1006);
    w32(buf, 0x2008, 0);
    w32(buf, 0x200C, 0x1100);
    w32(buf, 0x2010, 0x1106);
    w32(buf, 0x2014, 0);

    let key = unsafe { module_key(base, pe.len) };
    // Write a tiny profile containing ONLY the runtime-only block 0x1200.
    let ppath = profile_file("union_test.dll", &key.image_hash);
    std::fs::create_dir_all(ppath.parent().unwrap()).unwrap();
    std::fs::write(&ppath, "1200\t1\n").unwrap();

    let mut pool = WorkerCaches::new();
    let job = BgJob {
        name: "union_test.dll".to_string(),
        base,
        size: pe.len,
        key,
        install: false,
    };
    unsafe { bg_build(&mut pool, job, QOS_CLASS_BACKGROUND) };

    let cpath = cache_file("union_test.dll", &key);
    let bytes = std::fs::read(&cpath).expect("bg_build must write .aot cache");
    let (_, _, img, _) = decode(&bytes).expect("decode written .aot cache");
    let ips: std::collections::HashSet<u64> = img.blocks.iter().map(|b| b.ip).collect();
    assert!(ips.contains(&(base64 + 0x1000)), "static root 0x1000 must not be clobbered");
    assert!(ips.contains(&(base64 + 0x1100)), "static root 0x1100 must not be clobbered");
    assert!(ips.contains(&(base64 + 0x1200)), "profile root 0x1200 must be included");

    match prev_aot_dir {
        Some(v) => std::env::set_var("PORT_AOT_DIR", v),
        None => std::env::remove_var("PORT_AOT_DIR"),
    }
    match prev_aw2_dir {
        Some(v) => std::env::set_var("AW2_DLL_AOT_DIR", v),
        None => std::env::remove_var("AW2_DLL_AOT_DIR"),
    }
}

/// `Image::release_code_heap` must free the heap `Vec<u32>` after copying into `MAP_JIT`
/// while preserving `code_bytes()` and `bank_end()`.
#[test]
fn image_release_code_heap_frees_vec_and_preserves_metadata() {
    let mut pe = TestMappedBuf::alloc(0x2000, 0x2_3F34_0000);
    let base = pe.base() as u64;
    let buf = pe.as_slice_mut();
    buf[0x100..0x106].copy_from_slice(&[0xB8, 0x42, 0, 0, 0, 0xC3]);

    let mut bc = Box::new(BlockCache::new());
    let mut img = unsafe { build_image(&mut *bc, &[base + 0x100], BUILD_VBASE) }.expect("build_image");
    let bytes_before = img.code_bytes();
    let end_before = img.bank_end(0);
    assert!(bytes_before > 0);
    assert!(!img.code.is_empty());

    img.release_code_heap();
    assert!(img.code.is_empty());
    assert_eq!(img.code.capacity(), 0);
    assert_eq!(img.code_bytes(), bytes_before);
    assert_eq!(img.bank_end(0), end_before);
}

/// Static `.pdata`/`.xdata` unwind discovery must seed FH4 (`FuncInfo4` unwind actions,
/// `TryBlockMap4`/`HandlerMap4` catch funclets + continuations), FH3 (`FuncInfo` unwind + catch
/// handlers), and `UNW_FLAG_CHAININFO` chained unwind handlers.
#[test]
fn static_unwind_discovers_fh4_fh3_and_chained_handlers() {
    use super::callbacks::{discover_all_callback_roots, CallbackKind, CallbackRoot};

    let mut pe = TestMappedBuf::alloc(0x4000, 0x2_3F38_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    // .text @ 0x1000..0x2000, .rdata/.pdata @ 0x2000..0x3800, 3 RUNTIME_FUNCTIONs @ 0x2000 (36B)
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x1000, 0x2000, 0x1800, None, Some((0x2000, 36)));

    let put_fn = |b: &mut [u8], rva: usize, imm: u8| {
        b[rva..rva + 6].copy_from_slice(&[0xB8, imm, 0, 0, 0, 0xC3]);
    };
    put_fn(buf, 0x1000, 1); // FH4 function body
    put_fn(buf, 0x1080, 2); // FH4 personality
    put_fn(buf, 0x1100, 3); // FH4 UWMap4 unwind action
    put_fn(buf, 0x1120, 4); // FH4 HandlerMap4 catch funclet
    put_fn(buf, 0x1140, 5); // FH4 HandlerMap4 continuation
    put_fn(buf, 0x1200, 6); // FH3 function body
    put_fn(buf, 0x1280, 7); // FH3 personality
    put_fn(buf, 0x1300, 8); // FH3 unwind action
    put_fn(buf, 0x1320, 9); // FH3 catch handler
    put_fn(buf, 0x1400, 10); // Chained child body
    put_fn(buf, 0x1420, 11); // Chained parent body
    put_fn(buf, 0x1440, 12); // Chained parent handler

    // Entry 0: FH4 function @ 0x1000..0x1040 -> UNWIND_INFO @ 0x2100
    w32(buf, 0x2000, 0x1000);
    w32(buf, 0x2004, 0x1040);
    w32(buf, 0x2008, 0x2100);
    buf[0x2100] = 0x01 | (1 << 3); // v1, UNW_FLAG_EHANDLER
    w32(buf, 0x2104, 0x1080); // personality RVA
    w32(buf, 0x2108, 0x2200); // FuncInfo4 RVA (single u32 RVA)
    // FuncInfo4 @ 0x2200: header = 0x08 (uwMap) | 0x10 (tryBlockMap) = 0x18
    buf[0x2200] = 0x18;
    w32(buf, 0x2201, 0x2220); // dispUnwindMap
    w32(buf, 0x2205, 0x2240); // dispTryBlockMap
    w32(buf, 0x2209, 0);      // dispIPtoStateMap (0 = none)
    // UWMap4 @ 0x2220: count=1 (varint 0x02 => 1), entry: (nextOff=0, type=1 -> (0<<2)|1=1 => varint 0x02), action=0x1100, obj=0 (varint 0x00)
    buf[0x2220] = 0x02;
    buf[0x2221] = 0x02;
    w32(buf, 0x2222, 0x1100);
    buf[0x2226] = 0x00;
    // TryBlockMap4 @ 0x2240: count=1 (varint 0x02), tryLow=0 (0x00), tryHigh=0 (0x00), catchHigh=1 (0x02), dispHandlerArray=0x2260
    buf[0x2240] = 0x02;
    buf[0x2241] = 0x00;
    buf[0x2242] = 0x00;
    buf[0x2243] = 0x02;
    w32(buf, 0x2244, 0x2260);
    // HandlerMap4 @ 0x2260: count=1 (varint 0x02), header = 0x08 (cont is RVA) | (1<<4) (1 cont addr) = 0x18
    buf[0x2260] = 0x02;
    buf[0x2261] = 0x18;
    w32(buf, 0x2262, 0x1120); // catch funclet RVA
    w32(buf, 0x2266, 0x1140); // continuation RVA

    // Entry 1: FH3 function @ 0x1200..0x1240 -> UNWIND_INFO @ 0x2300
    w32(buf, 0x200C, 0x1200);
    w32(buf, 0x2010, 0x1240);
    w32(buf, 0x2014, 0x2300);
    buf[0x2300] = 0x01 | (1 << 3);
    w32(buf, 0x2304, 0x1280);
    w32(buf, 0x2308, 0x2400); // FuncInfo3 RVA
    // FuncInfo3 @ 0x2400
    w32(buf, 0x2400, 0x1993_0522);
    w32(buf, 0x2404, 1); // maxState
    w32(buf, 0x2408, 0x2440); // dispUnwindMap
    w32(buf, 0x240C, 1); // nTryBlocks
    w32(buf, 0x2410, 0x2460); // dispTryBlockMap
    // UnwindMapEntry @ 0x2440: toState=-1, action=0x1300
    w32(buf, 0x2440, u32::MAX);
    w32(buf, 0x2444, 0x1300);
    // TryBlockMapEntry @ 0x2460 (20 bytes): tryLow=0, tryHigh=0, catchHigh=1, nCatches=1, dispHandlerArray=0x2480
    w32(buf, 0x2460, 0);
    w32(buf, 0x2464, 0);
    w32(buf, 0x2468, 1);
    w32(buf, 0x246C, 1);
    w32(buf, 0x2470, 0x2480);
    // HandlerType @ 0x2480 (20 bytes): adjectives=0, dispType=0, dispCatchObj=0, dispOfHandler=0x1320, dispFrame=0
    w32(buf, 0x248C, 0x1320);

    // Entry 2: Chained child @ 0x1400..0x1410 -> UNWIND_INFO @ 0x2500 with UNW_FLAG_CHAININFO -> 0x2520 (handler 0x1440)
    w32(buf, 0x2018, 0x1400);
    w32(buf, 0x201C, 0x1410);
    w32(buf, 0x2020, 0x2500);
    buf[0x2500] = 0x01 | (4 << 3); // UNW_FLAG_CHAININFO
    w32(buf, 0x2504, 0x1420);
    w32(buf, 0x2508, 0x1430);
    w32(buf, 0x250C, 0x2520);
    buf[0x2520] = 0x01 | (2 << 3); // UNW_FLAG_UHANDLER
    w32(buf, 0x2524, 0x1440);

    let roots = unsafe { discover_all_callback_roots("unwind_test.dll", base, pe.len) };
    let has = |rva: u32, kind: CallbackKind| roots.contains(&CallbackRoot { rva, kind });
    assert!(has(0x1080, CallbackKind::UnwindHandler), "FH4 personality");
    assert!(has(0x1100, CallbackKind::UnwindHandler), "FH4 UWMap4 action: {roots:?}");
    assert!(has(0x1120, CallbackKind::UnwindHandler), "FH4 catch funclet: {roots:?}");
    assert!(has(0x1140, CallbackKind::EhContinuation), "FH4 continuation: {roots:?}");
    assert!(has(0x1280, CallbackKind::UnwindHandler), "FH3 personality");
    assert!(has(0x1300, CallbackKind::UnwindHandler), "FH3 unwind action: {roots:?}");
    assert!(has(0x1320, CallbackKind::UnwindHandler), "FH3 catch handler: {roots:?}");
    assert!(has(0x1440, CallbackKind::UnwindHandler), "chained parent unwind handler: {roots:?}");
}

/// Static jump-table discovery must recognize branchless `cmov`-clamped indices and 16-bit
/// signed/unsigned offset tables (`movzx`/`movsx word ptr [tbl + idx*2]`).
#[test]
fn jumptable_discovers_cmov_clamped_and_16bit_offset_tables() {
    use iced_x86::code_asm::*;

    let mut pe = TestMappedBuf::alloc(0x4000, 0x2_3F3C_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x1000, 0x2000, 0x1000, None, None);

    // Targets for switch 1 (cmov-clamped 32-bit RVA table) at 0x1400..0x1430
    // Targets for switch 2 (16-bit unsigned offset table) at 0x1500..0x1530
    // Targets for switch 3 (16-bit signed offset table with shl 1) at 0x1600..0x1630
    let put_case = |b: &mut [u8], rva: usize, v: u8| {
        b[rva..rva + 6].copy_from_slice(&[0xB8, v, 0, 0, 0, 0xC3]);
    };
    for i in 0..4usize {
        put_case(buf, 0x1400 + i * 0x10, 0x10 + i as u8);
        put_case(buf, 0x1500 + i * 0x10, 0x20 + i as u8);
        put_case(buf, 0x1600 + i * 0x10, 0x30 + i as u8);
    }

    // Table 1 @ 0x2000: 4 x i32 offsets relative to 0x2000
    for i in 0..4u32 {
        let target = 0x1400 + i * 0x10;
        w32(buf, 0x2000 + (i as usize) * 4, (target as i32 - 0x2000i32) as u32);
    }
    // Table 2 @ 0x2020: 4 x u16 offsets relative to 0x1500
    for i in 0..4u16 {
        w16(buf, 0x2020 + (i as usize) * 2, i * 0x10);
    }
    // Table 3 @ 0x2040: 4 x i16 offsets relative to 0x1620 (negative & positive!)
    for i in 0..4i16 {
        let off = (i * 0x10) - 0x20;
        w16(buf, 0x2040 + (i as usize) * 2, off as u16);
    }

    // Helper to append `lea reg, [rip + (target_rva - next_rva)]` (7 bytes).
    let emit_lea_rip = |a: &mut CodeAssembler, start_rva: u32, reg_code: u8, target_rva: u32| {
        let cur_len = a.assemble(base64 + start_rva as u64).unwrap().len() as u32;
        let next_rva = start_rva + cur_len + 7;
        let rex = 0x48 | ((reg_code >> 3) << 2);
        let modrm = 0x05 | ((reg_code & 7) << 3);
        let disp = (target_rva as i32 - next_rva as i32).to_le_bytes();
        a.db(&[rex, 0x8D, modrm, disp[0], disp[1], disp[2], disp[3]]).unwrap();
    };

    // Switch 1 @ 0x1000: cmov-clamped (`cmp ecx, 3; mov eax, 3; cmovb eax, ecx; lea rdx, [rip+0x2000]; movsxd rcx, [rdx+rax*4]; add rcx, rdx; jmp rcx`)
    let mut a = CodeAssembler::new(64).unwrap();
    a.cmp(ecx, 3).unwrap();
    a.mov(eax, 3).unwrap();
    a.cmovb(eax, ecx).unwrap();
    emit_lea_rip(&mut a, 0x1000, 2 /* rdx */, 0x2000);
    a.movsxd(rcx, dword_ptr(rdx + rax * 4)).unwrap();
    a.add(rcx, rdx).unwrap();
    a.jmp(rcx).unwrap();
    let s1 = a.assemble(base64 + 0x1000).unwrap();
    buf[0x1000..0x1000 + s1.len()].copy_from_slice(&s1);

    // Switch 2 @ 0x1100: unsigned 16-bit offset table (`cmp ecx, 3; ja default; lea rdx, [rip+0x2020]; movzx eax, word [rdx+rcx*2]; lea r8, [rip+0x1500]; add rax, r8; jmp rax`)
    let mut a = CodeAssembler::new(64).unwrap();
    a.cmp(ecx, 3).unwrap();
    // `ja +24` (skip switch body straight to `ret`) — compute exact body size using label after `db`.
    let mut def2 = a.create_label();
    a.ja(def2).unwrap();
    // Assemble prefix up to `lea` without binding `def2` by computing offset from known prefix length:
    // `cmp ecx, 3` (3B) + `ja rel8` (2B) = 5B -> lea rdx @ +5 (7B, next = 0x110C)
    let d_tbl2 = (0x2020i32 - 0x110Ci32).to_le_bytes();
    a.db(&[0x48, 0x8D, 0x15, d_tbl2[0], d_tbl2[1], d_tbl2[2], d_tbl2[3]]).unwrap();
    a.movzx(eax, word_ptr(rdx + rcx * 2)).unwrap(); // 4B -> ends at 0x1110
    // `lea r8, [rip + ...]` @ +16 (7B, next = 0x1117)
    let d_base2 = (0x1500i32 - 0x1117i32).to_le_bytes();
    a.db(&[0x4C, 0x8D, 0x05, d_base2[0], d_base2[1], d_base2[2], d_base2[3]]).unwrap();
    a.add(rax, r8).unwrap();
    a.jmp(rax).unwrap();
    a.set_label(&mut def2).unwrap();
    a.ret().unwrap();
    let s2 = a.assemble(base64 + 0x1100).unwrap();
    buf[0x1100..0x1100 + s2.len()].copy_from_slice(&s2);

    // Switch 3 @ 0x1200: signed 16-bit offset table with `shl rcx, 1`
    let mut a = CodeAssembler::new(64).unwrap();
    let mut def3 = a.create_label();
    a.cmp(ecx, 3).unwrap(); // 3B
    a.ja(def3).unwrap();    // 2B -> +5
    let d_tbl3 = (0x2040i32 - 0x120Ci32).to_le_bytes();
    a.db(&[0x48, 0x8D, 0x15, d_tbl3[0], d_tbl3[1], d_tbl3[2], d_tbl3[3]]).unwrap(); // 7B -> +12 (0x120C)
    a.shl(rcx, 1).unwrap(); // 3B -> +15 (0x120F)
    a.movsx(rax, word_ptr(rdx + rcx)).unwrap(); // 5B (48 0F BF 04 0A) -> +20 (0x1214)
    let d_base3 = (0x1620i32 - 0x121Bi32).to_le_bytes();
    a.db(&[0x4C, 0x8D, 0x05, d_base3[0], d_base3[1], d_base3[2], d_base3[3]]).unwrap(); // 7B -> +27 (0x121B)
    a.add(rax, r8).unwrap();
    a.jmp(rax).unwrap();
    a.set_label(&mut def3).unwrap();
    a.ret().unwrap();
    let s3 = a.assemble(base64 + 0x1200).unwrap();
    buf[0x1200..0x1200 + s3.len()].copy_from_slice(&s3);

    let mut bc = Box::new(BlockCache::new());
    let (ips, _) = unsafe { discover(&mut *bc, base, pe.len, &[0x1000, 0x1100, 0x1200], DEFAULT_AOT_CLOSURE) };
    for i in 0..4u64 {
        assert!(ips.contains(&(base64 + 0x1400 + i * 0x10)), "cmov switch target {i} missing");
        assert!(ips.contains(&(base64 + 0x1500 + i * 0x10)), "u16 switch target {i} missing");
        assert!(ips.contains(&(base64 + 0x1600 + i * 0x10)), "i16 switch target {i} missing");
    }
}

/// 1-shot `interp_fast` misses (before `JitCache` tier-up) and `static_only` misses must record
/// the missed RVA via `record_runtime_callback` so cold blocks feed back into offline prewarm.
#[test]
fn one_shot_and_static_only_misses_feed_callbacks() {
    use super::callbacks::{
        clear_runtime_callbacks_for_test, flush_runtime_callbacks, load_replayed_callback_roots,
        CallbackKind,
    };

    let dir = test_dir("miss-feedback");
    let prev_aot_dir = std::env::var_os("PORT_AOT_DIR");
    let prev_aw2_dir = std::env::var_os("AW2_DLL_AOT_DIR");
    std::env::set_var("PORT_AOT_DIR", &dir);
    std::env::remove_var("AW2_DLL_AOT_DIR");
    clear_runtime_callbacks_for_test();

    let mut pe = TestMappedBuf::alloc(0x2000, 0x2_3F40_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x1000, 0x1800, 0x400, None, None);
    buf[0x1000..0x1006].copy_from_slice(&[0xB8, 0x11, 0, 0, 0, 0xC3]);
    buf[0x1040..0x1046].copy_from_slice(&[0xB8, 0x22, 0, 0, 0, 0xC3]);

    // Register module in MAPPED so `record_runtime_callback` maps guest IP -> (name, rva).
    super::runtime::module_mapped("miss_feed.dll", base, pe.len);

    let mut bc = Box::new(BlockCache::new());
    // 1. Dynamic 1-shot miss with hot=4 returns None on first hit, yet MUST record the RVA.
    let mut jc = jit::JitCache::new();
    unsafe { jc.warm() };
    jc.test_set_hot(4);
    let r = unsafe { jc.lookup(base64 + 0x1000, &mut *bc) };
    assert_eq!(r, None, "1st hit with hot=4 should return None to interp_fast");

    // 2. static_only miss (iOS / static Mach-O) returns None, yet MUST record the RVA.
    let mut jc_static = jit::JitCache::new();
    jc_static.test_set_static_only(true);
    let r2 = unsafe { jc_static.lookup(base64 + 0x1040, &mut *bc) };
    assert_eq!(r2, None);

    flush_runtime_callbacks();
    let replayed = unsafe { load_replayed_callback_roots("miss_feed.dll", base, pe.len) };
    assert!(
        replayed.iter().any(|c| c.rva == 0x1000 && c.kind == CallbackKind::GenericCallback),
        "1-shot interp_fast miss must feed back into callback replay: {replayed:?}"
    );
    assert!(
        replayed.iter().any(|c| c.rva == 0x1040 && c.kind == CallbackKind::GenericCallback),
        "static_only miss must feed back into callback replay: {replayed:?}"
    );

    MAPPED.lock().unwrap().retain(|m| m.base != base);
    clear_runtime_callbacks_for_test();
    match prev_aot_dir {
        Some(v) => std::env::set_var("PORT_AOT_DIR", v),
        None => std::env::remove_var("PORT_AOT_DIR"),
    }
    match prev_aw2_dir {
        Some(v) => std::env::set_var("AW2_DLL_AOT_DIR", v),
        None => std::env::remove_var("AW2_DLL_AOT_DIR"),
    }
}

/// PE `VolatileMetadata` TSO elision: off by default (preserving full TSO everywhere); when opted
/// in via `PORT_JIT_VOLATILE_META=1`, covered non-volatile loads/stores emit plain ARM64
/// `ldr`/`str`, listed volatile RVAs keep `ldapr`/`ldapur`/`stlr`/`stlur`, `LOCK` atomics stay
/// unconditionally ordered, uncovered ranges keep full TSO, and `PORT_JIT_VOLATILE_META=0`
/// restores full TSO everywhere.
#[test]
fn volatile_metadata_elides_non_volatile_and_preserves_volatile_and_atomics() {
    use iced_x86::code_asm::*;

    let is_tso_ld = |w: u32| (w & 0x3FFF_FC00) == 0x38BF_C000 || (w & 0x3FE0_0C00) == 0x1940_0000;
    let is_tso_st = |w: u32| (w & 0x3FFF_FC00) == 0x089F_FC00 || (w & 0x3FE0_0C00) == 0x1900_0000;

    let mut pe = TestMappedBuf::alloc(0x2000, 0x2_3F44_0000);
    let base = pe.base() as u64;
    let buf = pe.as_slice_mut();

    // Block A @ 0x1000 (covered, non-volatile): mov rax, [rcx]; mov [rdx], rax; ret
    let mut a = CodeAssembler::new(64).unwrap();
    a.mov(rax, qword_ptr(rcx)).unwrap();
    a.mov(qword_ptr(rdx), rax).unwrap();
    a.ret().unwrap();
    let blk_nv = a.assemble(base + 0x1000).unwrap();
    buf[0x1000..0x1000 + blk_nv.len()].copy_from_slice(&blk_nv);

    // Block B @ 0x1040 (covered, BOTH load & store listed in VolatileAccessTable)
    let mut a = CodeAssembler::new(64).unwrap();
    a.mov(rax, qword_ptr(rcx)).unwrap();
    let vol_store_off = a.assemble(base + 0x1040).unwrap().len() as u32;
    a.mov(qword_ptr(rdx), rax).unwrap();
    a.ret().unwrap();
    let blk_vol = a.assemble(base + 0x1040).unwrap();
    buf[0x1040..0x1040 + blk_vol.len()].copy_from_slice(&blk_vol);

    // Block C @ 0x1080 (covered, LOCK XADD — NOT in VolatileAccessTable, must stay atomic!)
    let mut a = CodeAssembler::new(64).unwrap();
    a.lock().xadd(qword_ptr(rcx), rax).unwrap();
    a.ret().unwrap();
    let blk_lock = a.assemble(base + 0x1080).unwrap();
    buf[0x1080..0x1080 + blk_lock.len()].copy_from_slice(&blk_lock);

    // Block D @ 0x1200 (OUTSIDE covered range [0x1000, 0x1100): must keep full TSO!)
    let mut a = CodeAssembler::new(64).unwrap();
    a.mov(rax, qword_ptr(rcx)).unwrap();
    a.mov(qword_ptr(rdx), rax).unwrap();
    a.ret().unwrap();
    let blk_uncov = a.assemble(base + 0x1200).unwrap();
    buf[0x1200..0x1200 + blk_uncov.len()].copy_from_slice(&blk_uncov);

    struct Guard(u64);
    impl Drop for Guard {
        fn drop(&mut self) {
            test_unregister_volatile_meta(self.0);
            crate::emu::mem::TEST_VOLATILE_META.with(|c| c.set(None));
        }
    }
    let _g = Guard(base);
    test_register_volatile_meta(
        base,
        pe.len as u64,
        &[(0x1000, 0x1100)],
        &[0x1040, 0x1040 + vol_store_off],
    );

    let words_of = |ip: u64| -> Vec<u32> {
        let mut bc = Box::new(BlockCache::new());
        let img = unsafe { build_image(&mut *bc, &[ip], BUILD_VBASE) }.expect("build_image");
        let b = &img.blocks[0];
        let start = (b.code_off as usize - AOT_STUBS_BYTES) / 4;
        let end = start + (b.main as usize);
        img.code[start..end].to_vec()
    };

    // Default (PORT_JIT_VOLATILE_META unset): elision is OFF, even inside covered ranges.
    struct EnvRestore(Option<std::ffi::OsString>);
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match self.0.take() {
                Some(v) => std::env::set_var("PORT_JIT_VOLATILE_META", v),
                None => std::env::remove_var("PORT_JIT_VOLATILE_META"),
            }
        }
    }
    {
        let _env_guard = EnvRestore(std::env::var_os("PORT_JIT_VOLATILE_META"));
        std::env::remove_var("PORT_JIT_VOLATILE_META");
        crate::emu::mem::TEST_VOLATILE_META.with(|c| c.set(None));
        assert!(
            !crate::emu::mem::volatile_meta_enabled(),
            "PORT_JIT_VOLATILE_META must default off"
        );
        let key_default = jit::aot_knob_bits();
        let w_default = words_of(base + 0x1000);
        assert!(w_default.iter().any(|&w| is_tso_ld(w)), "default must keep TSO load");
        assert!(w_default.iter().any(|&w| is_tso_st(w)), "default must keep TSO store");

        // Opt-in via env PORT_JIT_VOLATILE_META=1 enables elision and partitions the AOT key.
        std::env::set_var("PORT_JIT_VOLATILE_META", "1");
        assert!(
            crate::emu::mem::volatile_meta_enabled(),
            "PORT_JIT_VOLATILE_META=1 must opt in to elision"
        );
        let key_opt_in = jit::aot_knob_bits();
        assert_ne!(
            key_default, key_opt_in,
            "PORT_JIT_VOLATILE_META default-off vs =1 must produce distinct AOT knob bits"
        );
        let w_env_on = words_of(base + 0x1000);
        assert!(!w_env_on.iter().any(|&w| is_tso_ld(w)), "PORT_JIT_VOLATILE_META=1 must elide TSO load");
        assert!(!w_env_on.iter().any(|&w| is_tso_st(w)), "PORT_JIT_VOLATILE_META=1 must elide TSO store");

        std::env::set_var("PORT_JIT_VOLATILE_META", "0");
        assert!(
            !crate::emu::mem::volatile_meta_enabled(),
            "PORT_JIT_VOLATILE_META=0 must disable elision"
        );
    }

    // With PORT_JIT_VOLATILE_META=1:
    crate::emu::mem::TEST_VOLATILE_META.with(|c| c.set(Some(true)));
    let w_nv = words_of(base + 0x1000);
    assert!(!w_nv.iter().any(|&w| is_tso_ld(w)), "non-volatile covered load must elide TSO");
    assert!(!w_nv.iter().any(|&w| is_tso_st(w)), "non-volatile covered store must elide TSO");

    let w_vol = words_of(base + 0x1040);
    assert!(w_vol.iter().any(|&w| is_tso_ld(w)), "listed volatile load must keep TSO");
    assert!(w_vol.iter().any(|&w| is_tso_st(w)), "listed volatile store must keep TSO");

    let w_lock = words_of(base + 0x1080);
    // LSE `ldaddal` (0xF8E0_0000 mask 0xFFE0_FC00) or LL/SC `ldaxr`/`stlxr` (0xC85F_FC00)
    let has_atomic = w_lock
        .iter()
        .any(|&w| (w & 0xFFE0_FC00) == 0xF8E0_0000 || (w & 0xFFFF_FC00) == 0xC85F_FC00);
    assert!(has_atomic, "LOCK XADD inside covered range must remain unconditionally atomic");

    let w_uncov = words_of(base + 0x1200);
    assert!(w_uncov.iter().any(|&w| is_tso_ld(w)), "uncovered load must keep TSO");
    assert!(w_uncov.iter().any(|&w| is_tso_st(w)), "uncovered store must keep TSO");

    // Runtime-modified code overlapping a covered PE range must disable VolatileMetadata elision
    // in live JIT translations (uses an isolated high-VA mapping so `note_code_region` never
    // merges with `pe` or other tests' code arenas under `SLACK = 16 MiB`).
    {
        let mut smc_pe = TestMappedBuf::alloc(0x2000, 0x330_0000_0000);
        let smc_base = smc_pe.base() as u64;
        assert!(smc_base >= 0x100_0000_0000, "isolated SMC PE landed too low: {smc_base:#x}");
        let smc_buf = smc_pe.as_slice_mut();
        let mut a = CodeAssembler::new(64).unwrap();
        a.mov(rax, qword_ptr(rcx)).unwrap();
        a.mov(qword_ptr(rdx), rax).unwrap();
        a.ret().unwrap();
        let blk_smc = a.assemble(smc_base + 0x1000).unwrap();
        smc_buf[0x1000..0x1000 + blk_smc.len()].copy_from_slice(&blk_smc);

        let _smc_guard = Guard(smc_base);
        test_register_volatile_meta(smc_base, smc_pe.len as u64, &[(0x1000, 0x1100)], &[]);
        let mut bc = Box::new(BlockCache::new());
        // Before `note_code_region`, live JIT elides TSO inside covered range.
        let w_before = unsafe { jit::test_translate_live_words(smc_base + 0x1000, &mut *bc) }
            .expect("live translate before SMC");
        assert!(!w_before.iter().any(|&w| is_tso_ld(w)), "covered live JIT before SMC elides load TSO");
        assert!(!w_before.iter().any(|&w| is_tso_st(w)), "covered live JIT before SMC elides store TSO");

        // After `note_code_region`, live JIT MUST keep full TSO even inside the covered range.
        let smc_lo = (smc_base as usize) + 0x1000;
        crate::emu::mem::note_code_region(smc_lo, smc_lo + blk_smc.len());
        let w_after = unsafe { jit::test_translate_live_words(smc_base + 0x1000, &mut *bc) }
            .expect("live translate after SMC");
        assert!(
            w_after.iter().any(|&w| is_tso_ld(w)),
            "runtime-modified code inside covered range must keep TSO load"
        );
        assert!(
            w_after.iter().any(|&w| is_tso_st(w)),
            "runtime-modified code inside covered range must keep TSO store"
        );
    }

    // With PORT_JIT_VOLATILE_META=0: even covered non-volatile block keeps full TSO.
    crate::emu::mem::TEST_VOLATILE_META.with(|c| c.set(Some(false)));
    let w_off = words_of(base + 0x1000);
    assert!(w_off.iter().any(|&w| is_tso_ld(w)), "PORT_JIT_VOLATILE_META=0 must keep TSO load");
    assert!(w_off.iter().any(|&w| is_tso_st(w)), "PORT_JIT_VOLATILE_META=0 must keep TSO store");
}

/// `PORT_JIT_TSO_VEC` and `PORT_JIT_TSO_MEMCPY` independently toggle vector barriers and bulk
/// string/memcpy ordering without disabling scalar TSO.
#[test]
fn tso_vec_and_tso_memcpy_independent_codegen_switches() {
    use iced_x86::code_asm::*;

    let is_tso_ld = |w: u32| (w & 0x3FFF_FC00) == 0x38BF_C000 || (w & 0x3FE0_0C00) == 0x1940_0000;
    let is_tso_st = |w: u32| (w & 0x3FFF_FC00) == 0x089F_FC00 || (w & 0x3FE0_0C00) == 0x1900_0000;
    const DMB_ISHLD: u32 = 0xD503_39BF;
    const DMB_ISHST: u32 = 0xD503_3ABF;

    let mut pe = TestMappedBuf::alloc(0x2000, 0x2_3F48_0000);
    let base = pe.base() as u64;
    let buf = pe.as_slice_mut();

    // Scalar block @ 0x100
    let mut a = CodeAssembler::new(64).unwrap();
    a.mov(rax, qword_ptr(rcx)).unwrap();
    a.mov(qword_ptr(rdx), rax).unwrap();
    a.ret().unwrap();
    let b_sc = a.assemble(base + 0x100).unwrap();
    buf[0x100..0x100 + b_sc.len()].copy_from_slice(&b_sc);

    // Vector block @ 0x200
    let mut a = CodeAssembler::new(64).unwrap();
    a.movdqu(xmm0, xmmword_ptr(rcx)).unwrap();
    a.movdqu(xmmword_ptr(rdx), xmm0).unwrap();
    a.ret().unwrap();
    let b_vec = a.assemble(base + 0x200).unwrap();
    buf[0x200..0x200 + b_vec.len()].copy_from_slice(&b_vec);

    // Bulk rep movsq block @ 0x300
    let mut a = CodeAssembler::new(64).unwrap();
    a.rep().movsq().unwrap();
    a.ret().unwrap();
    let b_rep = a.assemble(base + 0x300).unwrap();
    buf[0x300..0x300 + b_rep.len()].copy_from_slice(&b_rep);

    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            crate::emu::mem::TEST_NO_TSO.with(|c| c.set(false));
            crate::emu::mem::TEST_TSO_VEC.with(|c| c.set(None));
            crate::emu::mem::TEST_TSO_MEMCPY.with(|c| c.set(None));
        }
    }
    let _g = Guard;

    let words_of = |ip: u64| -> Vec<u32> {
        let mut bc = Box::new(BlockCache::new());
        let img = unsafe { build_image(&mut *bc, &[ip], BUILD_VBASE) }.expect("build_image");
        let b = &img.blocks[0];
        let start = (b.code_off as usize - AOT_STUBS_BYTES) / 4;
        let end = start + (b.main as usize);
        img.code[start..end].to_vec()
    };

    // Default (all on): scalar, vec, and rep movsq all ordered (vector stores use `stlur`
    // lanes when `FEAT_LRCPC2` is available, or `dmb ishst` otherwise).
    let has_vec_tso_st = |w: &[u32]| w.contains(&DMB_ISHST) || w.iter().any(|&x| is_tso_st(x));
    let w_vec_on = words_of(base + 0x200);
    assert!(w_vec_on.contains(&DMB_ISHLD) && has_vec_tso_st(&w_vec_on));
    let w_rep_on = words_of(base + 0x300);
    assert!(w_rep_on.iter().any(|&w| is_tso_ld(w)) && w_rep_on.iter().any(|&w| is_tso_st(w)));

    // PORT_JIT_TSO_VEC=0: vector drops DMB barriers, scalar and rep movsq keep TSO.
    crate::emu::mem::TEST_TSO_VEC.with(|c| c.set(Some(false)));
    let w_vec_off = words_of(base + 0x200);
    assert!(!w_vec_off.contains(&DMB_ISHLD) && !has_vec_tso_st(&w_vec_off));
    let w_sc_still = words_of(base + 0x100);
    assert!(w_sc_still.iter().any(|&w| is_tso_ld(w)) && w_sc_still.iter().any(|&w| is_tso_st(w)));
    let w_rep_still = words_of(base + 0x300);
    assert!(w_rep_still.iter().any(|&w| is_tso_ld(w)) && w_rep_still.iter().any(|&w| is_tso_st(w)));

    // PORT_JIT_TSO_VEC=1, PORT_JIT_TSO_MEMCPY=0: rep movsq drops TSO, scalar & vector keep TSO.
    crate::emu::mem::TEST_TSO_VEC.with(|c| c.set(Some(true)));
    crate::emu::mem::TEST_TSO_MEMCPY.with(|c| c.set(Some(false)));
    let w_rep_off = words_of(base + 0x300);
    assert!(!w_rep_off.iter().any(|&w| is_tso_ld(w)) && !w_rep_off.iter().any(|&w| is_tso_st(w)));
    let w_vec_still = words_of(base + 0x200);
    assert!(w_vec_still.contains(&DMB_ISHLD) && has_vec_tso_st(&w_vec_still));
    let w_sc_still2 = words_of(base + 0x100);
    assert!(w_sc_still2.iter().any(|&w| is_tso_ld(w)) && w_sc_still2.iter().any(|&w| is_tso_st(w)));

    // PORT_JIT_TSO=0, PORT_JIT_TSO_MEMCPY=1: scalar drops TSO while rep movsq keeps TSO.
    crate::emu::mem::TEST_NO_TSO.with(|c| c.set(true));
    crate::emu::mem::TEST_TSO_VEC.with(|c| c.set(None));
    crate::emu::mem::TEST_TSO_MEMCPY.with(|c| c.set(None));
    let key_all_off = jit::aot_knob_bits();
    crate::emu::mem::TEST_TSO_MEMCPY.with(|c| c.set(Some(true)));
    let key_memcpy_on = jit::aot_knob_bits();
    assert_ne!(
        key_all_off, key_memcpy_on,
        "PORT_JIT_TSO=0 with unset vs explicit PORT_JIT_TSO_MEMCPY=1 must produce distinct AOT keys"
    );
    crate::emu::mem::TEST_TSO_MEMCPY.with(|c| c.set(None));
    crate::emu::mem::TEST_TSO_VEC.with(|c| c.set(Some(true)));
    let key_vec_on = jit::aot_knob_bits();
    assert_ne!(
        key_all_off, key_vec_on,
        "PORT_JIT_TSO=0 with unset vs explicit PORT_JIT_TSO_VEC=1 must produce distinct AOT keys"
    );
    crate::emu::mem::TEST_TSO_VEC.with(|c| c.set(None));
    crate::emu::mem::TEST_TSO_MEMCPY.with(|c| c.set(Some(true)));
    assert!(!crate::emu::mem::tso());
    assert!(!crate::emu::mem::tso_vec());
    assert!(crate::emu::mem::tso_memcpy());
    let w_sc_off = words_of(base + 0x100);
    assert!(!w_sc_off.iter().any(|&w| is_tso_ld(w)) && !w_sc_off.iter().any(|&w| is_tso_st(w)));
    let w_rep_override = words_of(base + 0x300);
    assert!(
        w_rep_override.iter().any(|&w| is_tso_ld(w)) && w_rep_override.iter().any(|&w| is_tso_st(w)),
        "PORT_JIT_TSO=0 + PORT_JIT_TSO_MEMCPY=1 must preserve TSO on string/memcpy ops"
    );
}

/// `format::image_hash` must include parsed PE `IMAGE_VOLATILE_METADATA` so metadata-only PE
/// updates invalidate stale cached `.aot` translations even when `.text` bytes are unchanged.
#[test]
fn image_hash_tracks_volatile_metadata_changes() {
    use super::format::image_hash;

    let mut pe = TestMappedBuf::alloc(0x4000, 0x2_3F54_0000);
    let base = pe.base();
    let len = pe.len;
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x1000, 0x2000, 0x1000, None, None);
    buf[0x1000..0x1006].copy_from_slice(&[0xB8, 0x01, 0, 0, 0, 0xC3]);

    // DataDirectory[10] (Load Config) @ opt + 112 + 10*8
    let pe_off = u32::from_le_bytes(buf[0x3C..0x40].try_into().unwrap()) as usize;
    let dd10 = pe_off + 24 + 112 + 10 * 8;
    w32(buf, dd10, 0x2000);
    w32(buf, dd10 + 4, 0x118);

    // Load Config @ 0x2000 with VolatileMetadataPointer (+0x100) -> base + 0x2200
    w32(buf, 0x2000, 0x118);
    buf[0x2000 + 0x100..0x2000 + 0x108].copy_from_slice(&(base64 + 0x2200).to_le_bytes());

    // IMAGE_VOLATILE_METADATA @ 0x2200
    w32(buf, 0x2200, 24);
    w32(buf, 0x2204, 0x8003_8003);
    w32(buf, 0x2208, 0x2240); // VolatileAccessTable RVA
    w32(buf, 0x220C, 4);      // 1 entry
    w32(buf, 0x2210, 0x2260); // VolatileInfoRangeTable RVA
    w32(buf, 0x2214, 8);      // 1 range
    w32(buf, 0x2240, 0x1000); // volatile RVA = 0x1000
    w32(buf, 0x2260, 0x1000); // range start
    w32(buf, 0x2264, 0x0100); // range len

    let h1 = unsafe { image_hash(base, len) };
    // Change only VolatileAccessTable RVA (without touching .text): hash must change!
    w32(buf, 0x2240, 0x1004);
    let h2 = unsafe { image_hash(base, len) };
    assert_ne!(h1, h2, "changing VolatileAccessTable must invalidate AOT image_hash");

    // Change only VolatileInfoRangeTable length (without touching .text): hash must change!
    w32(buf, 0x2264, 0x0200);
    let h3 = unsafe { image_hash(base, len) };
    assert_ne!(h2, h3, "changing VolatileInfoRangeTable must invalidate AOT image_hash");

    // Clear VolatileMetadataPointer (no metadata): hash must change!
    buf[0x2000 + 0x100..0x2000 + 0x108].fill(0);
    let h4 = unsafe { image_hash(base, len) };
    assert_ne!(h3, h4, "removing VolatileMetadata must invalidate AOT image_hash");
}

/// Explicitly-listed `VolatileAccessTable` `[rsp+disp]` stack accesses must keep TSO ordering
/// (`ldapr`/`ldapur`/`stlr`/`stlur`) and must NOT fuse into plain `ldp`/`stp` pairs even when
/// `PORT_JIT_STACK_TSO=0` and `PORT_JIT_VOLATILE_META=1`. Non-volatile `[rsp+disp]` accesses
/// continue to emit plain `ldr`/`str`/`ldp`/`stp`.
#[test]
fn volatile_metadata_preserves_explicit_volatile_stack_accesses() {
    use iced_x86::code_asm::*;

    let mut pe = TestMappedBuf::alloc(0x4000, 0x2_3F58_0000);
    let base = pe.base() as u64;
    let buf = pe.as_slice_mut();

    // Block 1 @ +0x1000: adjacent [rsp+0x20]/[rsp+0x28] pair loads and stores where the second
    // load and first store are explicitly listed in `VolatileAccessTable`. Neither pair may fuse
    // into plain `ldp`/`stp`, and the listed RVAs must emit TSO load/store instructions.
    let mut a = CodeAssembler::new(64).unwrap();
    a.mov(rax, qword_ptr(rsp + 0x20)).unwrap();
    let vol_stack_ld_rva = 0x1000u32 + a.assemble(base + 0x1000).unwrap().len() as u32;
    a.mov(rcx, qword_ptr(rsp + 0x28)).unwrap();
    let vol_stack_st_rva = 0x1000u32 + a.assemble(base + 0x1000).unwrap().len() as u32;
    a.mov(qword_ptr(rsp + 0x30), rax).unwrap();
    a.mov(qword_ptr(rsp + 0x38), rcx).unwrap();
    a.ret().unwrap();
    let blk1 = a.assemble(base + 0x1000).unwrap();
    buf[0x1000..0x1000 + blk1.len()].copy_from_slice(&blk1);

    // Block 2 @ +0x1080: identical adjacent [rsp+disp] loads/stores NOT listed as volatile
    // (must still emit plain `ldp`/`stp` with zero TSO loads/stores under `PORT_JIT_STACK_TSO=0`).
    let mut a = CodeAssembler::new(64).unwrap();
    a.mov(rax, qword_ptr(rsp + 0x20)).unwrap();
    a.mov(rcx, qword_ptr(rsp + 0x28)).unwrap();
    a.mov(qword_ptr(rsp + 0x30), rax).unwrap();
    a.mov(qword_ptr(rsp + 0x38), rcx).unwrap();
    a.ret().unwrap();
    let blk2 = a.assemble(base + 0x1080).unwrap();
    buf[0x1080..0x1080 + blk2.len()].copy_from_slice(&blk2);

    struct Guard(u64);
    impl Drop for Guard {
        fn drop(&mut self) {
            crate::emu::mem::TEST_VOLATILE_META.with(|c| c.set(None));
            crate::emu::jit::TEST_STACK_TSO.with(|c| c.set(None));
            test_unregister_volatile_meta(self.0);
        }
    }
    let _g = Guard(base);
    test_register_volatile_meta(
        base,
        pe.len as u64,
        &[(0x1000, 0x1100)],
        &[vol_stack_ld_rva, vol_stack_st_rva],
    );
    crate::emu::mem::TEST_VOLATILE_META.with(|c| c.set(Some(true)));
    crate::emu::jit::TEST_STACK_TSO.with(|c| c.set(Some(false)));

    let is_tso_ld = |w: u32| (w & 0x3FFF_FC00) == 0x18BF_C000 || (w & 0x3FE0_0C00) == 0x1940_0000;
    let is_tso_st = |w: u32| (w & 0x3FFF_FC00) == 0x089F_FC00 || (w & 0x3FE0_0C00) == 0x1900_0000;
    // Signed-offset 64-bit `ldp`/`stp` targeting `g(4)` (`x23`): Rn = 23 (bits 9..5).
    let is_rsp_ldp = |w: u32| (w & 0xFFC0_03E0) == 0xA940_0000 | (23 << 5);
    let is_rsp_stp = |w: u32| (w & 0xFFC0_03E0) == 0xA900_0000 | (23 << 5);

    let words_of = |ip: u64| -> Vec<u32> {
        let mut bc = Box::new(BlockCache::new());
        let img = unsafe { build_image(&mut *bc, &[ip], BUILD_VBASE) }.expect("build_image");
        let b = &img.blocks[0];
        let start = (b.code_off as usize - AOT_STUBS_BYTES) / 4;
        let end = start + (b.main as usize);
        img.code[start..end].to_vec()
    };

    let w_vol = words_of(base + 0x1000);
    assert!(
        w_vol.iter().any(|&w| is_tso_ld(w)),
        "explicitly volatile [rsp+disp] load must keep TSO even with PORT_JIT_STACK_TSO=0"
    );
    assert!(
        w_vol.iter().any(|&w| is_tso_st(w)),
        "explicitly volatile [rsp+disp] store must keep TSO even with PORT_JIT_STACK_TSO=0"
    );
    assert!(
        !w_vol.iter().any(|&w| is_rsp_ldp(w)),
        "adjacent [rsp+disp] load pair containing an explicit volatile RVA must not fuse into plain ldp"
    );
    assert!(
        !w_vol.iter().any(|&w| is_rsp_stp(w)),
        "adjacent [rsp+disp] store pair containing an explicit volatile RVA must not fuse into plain stp"
    );

    let w_plain = words_of(base + 0x1080);
    assert!(
        !w_plain.iter().any(|&w| is_tso_ld(w)) && !w_plain.iter().any(|&w| is_tso_st(w)),
        "non-volatile [rsp+disp] accesses must remain plain under PORT_JIT_STACK_TSO=0"
    );
    assert!(
        w_plain.iter().any(|&w| is_rsp_ldp(w)) && w_plain.iter().any(|&w| is_rsp_stp(w)),
        "non-volatile adjacent [rsp+disp] pair must still fuse into ldp/stp under PORT_JIT_STACK_TSO=0"
    );
}

#[test]
fn aot_prewarm_skips_non_pe32_plus_and_wrong_machine_mapped_modules() {
    let mut pe32 = vec![0u8; 0x2000];
    pe32[0..2].copy_from_slice(b"MZ");
    w32(&mut pe32, 0x3C, 0x80);
    w32(&mut pe32, 0x80, 0x0000_4550);
    w16(&mut pe32, 0x84, 0x014C); // i386
    w16(&mut pe32, 0x94, 224);    // SizeOfOptionalHeader (PE32)
    w16(&mut pe32, 0x98, 0x010B); // PE32 magic

    let mut arm64 = vec![0u8; 0x2000];
    arm64[0..2].copy_from_slice(b"MZ");
    w32(&mut arm64, 0x3C, 0x80);
    w32(&mut arm64, 0x80, 0x0000_4550);
    w16(&mut arm64, 0x84, 0xAA64); // ARM64
    w16(&mut arm64, 0x94, 240);    // SizeOfOptionalHeader (PE32+)
    w16(&mut arm64, 0x98, 0x020B); // PE32+ magic

    let base_pe32 = pe32.as_ptr() as usize;
    let base_arm64 = arm64.as_ptr() as usize;
    assert!(unsafe { super::format::exec_sections(base_pe32, pe32.len()) }.is_empty());
    assert!(unsafe { super::format::exec_sections(base_arm64, arm64.len()) }.is_empty());

    super::runtime::module_mapped("synth_wrong_pe32.dll", base_pe32, pe32.len());
    super::runtime::module_mapped("synth_wrong_arm64.dll", base_arm64, arm64.len());

    let reports = aot_prewarm_all_mapped(0);

    if let Ok(mut v) = MAPPED.lock() {
        v.retain(|m| m.base != base_pe32 && m.base != base_arm64);
    }

    let r32 = reports
        .iter()
        .find(|r| r.module == "synth_wrong_pe32.dll")
        .expect("PE32 module should be reported as skipped");
    assert!(r32.cache_path.is_none());
    assert_eq!(r32.blocks, 0);
    assert!(
        r32.skipped_reason
            .as_deref()
            .is_some_and(|s| s.contains("not a PE32+ image")),
        "unexpected PE32 skipped_reason: {:?}",
        r32.skipped_reason
    );

    let r64 = reports
        .iter()
        .find(|r| r.module == "synth_wrong_arm64.dll")
        .expect("ARM64 module should be reported as skipped");
    assert!(r64.cache_path.is_none());
    assert_eq!(r64.blocks, 0);
    assert!(
        r64.skipped_reason
            .as_deref()
            .is_some_and(|s| s.contains("unsupported machine")),
        "unexpected ARM64 skipped_reason: {:?}",
        r64.skipped_reason
    );
}

/// `.pdata` root discovery must advance past leading `0xCC` (`int3`) alignment/guard bytes
/// inside a `.pdata` range, and static CFG closure must follow direct `jcc`/`jmp` edges from
/// a `.pdata` function into the strict interior of a sibling unchained `.pdata` range (e.g.
/// split-unwind embedded builtins or shared epilogue tails) while keeping normal cross-`.pdata`
/// function-entry tail-calls isolated.
#[test]
fn aot_pdata_leading_int3_and_cross_pdata_interior_branches() {
    let mut img = vec![0u8; 0x4000];
    // Minimal PE32+ with .text @ 0x1000..0x3000 and .rdata @ 0x3000..0x4000.
    img[0..2].copy_from_slice(b"MZ");
    w32(&mut img, 0x3C, 0x80);
    w32(&mut img, 0x80, 0x0000_4550);
    w16(&mut img, 0x84, 0x8664);
    w16(&mut img, 0x86, 2); // NumberOfSections
    w16(&mut img, 0x94, 0xF0); // SizeOfOptionalHeader
    let opt = 0x98usize;
    w16(&mut img, opt, 0x20B);
    w32(&mut img, opt + 108, 16); // NumberOfRvaAndSizes
    // DataDirectory[3]: Exception Directory (.pdata) @ 0x3200 (4 entries * 12 = 48 bytes)
    w32(&mut img, opt + 112 + 3 * 8, 0x3200);
    w32(&mut img, opt + 112 + 3 * 8 + 4, 48);

    let sec0 = opt + 0xF0;
    img[sec0..sec0 + 5].copy_from_slice(b".text");
    w32(&mut img, sec0 + 8, 0x2000);
    w32(&mut img, sec0 + 12, 0x1000);
    w32(&mut img, sec0 + 36, 0x6000_0020); // MEM_EXECUTE | MEM_READ | CNT_CODE

    let sec1 = sec0 + 40;
    img[sec1..sec1 + 6].copy_from_slice(b".rdata");
    w32(&mut img, sec1 + 8, 0x1000);
    w32(&mut img, sec1 + 12, 0x3000);
    w32(&mut img, sec1 + 36, 0x4000_0040);

    // .pdata[0] [0x1000, 0x1040): 4 leading `0xCC` bytes, then code @ 0x1004:
    //   0x1004: test ecx, ecx          (85 C9)
    //   0x1006: je   +0x4D -> 0x1055   (74 4D)  [strict interior of .pdata[1], past `int3`]
    //   0x1008: cmp  ecx, 1            (83 F9 01)
    //   0x100B: je   +0x73 -> 0x1080   (74 73)  [entry of .pdata[2] -> must stay cross]
    //   0x100D: jmp  +0x51 -> 0x1060   (EB 51)  [strict interior of .pdata[1]]
    img[0x1000..0x1004].copy_from_slice(&[0xCC, 0xCC, 0xCC, 0xCC]);
    img[0x1004..0x100F].copy_from_slice(&[
        0x85, 0xC9, 0x74, 0x4D, 0x83, 0xF9, 0x01, 0x74, 0x73, 0xEB, 0x51,
    ]);

    // .pdata[1] [0x1040, 0x1070): cold unwind fragment ending in `int3`, followed by
    // interior targets @ 0x1055 and 0x1060 unreachable from 0x1040:
    //   0x1040: call +0x3B -> 0x1080   (E8 3B 00 00 00)
    //   0x1045: int3                   (CC)
    //   0x1055: mov  eax, 11; ret      (B8 0B 00 00 00 C3)
    //   0x1060: mov  eax, 22; ret      (B8 16 00 00 00 C3)
    img[0x1040..0x1046].copy_from_slice(&[0xE8, 0x3B, 0x00, 0x00, 0x00, 0xCC]);
    img[0x1055..0x105B].copy_from_slice(&[0xB8, 0x0B, 0x00, 0x00, 0x00, 0xC3]);
    img[0x1060..0x1066].copy_from_slice(&[0xB8, 0x16, 0x00, 0x00, 0x00, 0xC3]);

    // .pdata[2] [0x1080, 0x10A0): normal independent function @ 0x1080 (with 4 leading 0xCC?
    // no, normal prologue; plus test a second leading-0xCC entry @ 0x10B0 that is all 0xCC).
    img[0x1080..0x1086].copy_from_slice(&[0xB8, 0x21, 0x00, 0x00, 0x00, 0xC3]);

    // .pdata[3] [0x10B0, 0x10B8): pure 0xCC trap range -> must stay at 0x10B0 without OOB.
    img[0x10B0..0x10B8].fill(0xCC);

    // .pdata entries @ 0x3200 (all unchained, UNWIND_INFO @ 0x3300):
    img[0x3300] = 0x01;
    let pdata_entries = [
        (0x1000u32, 0x1040u32, 0x3300u32),
        (0x1040, 0x1070, 0x3300),
        (0x1080, 0x10A0, 0x3300),
        (0x10B0, 0x10B8, 0x3300),
    ];
    for (i, &(b, e, u)) in pdata_entries.iter().enumerate() {
        let off = 0x3200 + i * 12;
        w32(&mut img, off, b);
        w32(&mut img, off + 4, e);
        w32(&mut img, off + 8, u);
    }

    let base = img.as_ptr() as usize;
    let base64 = base as u64;
    let size = img.len();

    let roots = unsafe { discover_pe_roots(base, size, 0) };
    assert_eq!(
        roots,
        vec![0x1004, 0x1040, 0x1080, 0x10B0],
        "leading 0xCC range must advance to first real instruction while all-0xCC keeps begin"
    );

    let mut bc = Box::new(BlockCache::new());
    let (ips_single, cl_single) =
        unsafe { discover(&mut *bc, base, size, &[0x1004], DEFAULT_AOT_CLOSURE) };
    assert!(ips_single.contains(&(base64 + 0x1004)), "seed entry 0x1004");
    assert!(ips_single.contains(&(base64 + 0x1008)), "fallthrough block 0x1008");
    assert!(
        ips_single.contains(&(base64 + 0x1055)),
        "cross-.pdata jcc into strict interior 0x1055 must be discovered"
    );
    assert!(
        ips_single.contains(&(base64 + 0x1060)),
        "cross-.pdata jmp into strict interior 0x1060 must be discovered"
    );
    assert!(
        !ips_single.contains(&(base64 + 0x1040)),
        "entry of sibling .pdata[1] must not be pulled in spuriously"
    );
    assert!(
        !ips_single.contains(&(base64 + 0x1080)),
        "cross-.pdata branch to another function's entry 0x1080 must remain isolated"
    );
    assert!(cl_single.cross >= 1, "expected cross-.pdata count for 0x1080 entry jump");

    let (ips_all, _) = unsafe { discover(&mut *bc, base, size, &roots, DEFAULT_AOT_CLOSURE) };
    for rva in [0x1004u64, 0x1008, 0x1040, 0x1055, 0x1060, 0x1080] {
        assert!(
            ips_all.contains(&(base64 + rva)),
            "full PE discovery missing expected block +{rva:#x}"
        );
    }
}

#[test]
fn aot_checksum64_matches_h128_and_parallel_decode_mmap_roundtrip() {
    use super::format::{decode_for_runtime, decode_with_threshold_for_test, H128};

    // 1. H128::checksum64 must be bit-for-bit identical to H128::new(0xC5).bytes(d).finish()[0]
    //    across every tail length 0..=128 and multi-kilobyte payloads.
    for len in (0usize..=128).chain([511, 512, 513, 4096, 8197]) {
        let data: Vec<u8> = (0..len).map(|i| ((i * 131 + 17) & 0xFF) as u8).collect();
        let mut h = H128::new(0xC5);
        h.bytes(&data);
        assert_eq!(
            H128::checksum64(&data),
            h.finish()[0],
            "H128::checksum64 mismatch at len={len}"
        );
    }

    // 2. Build a synthetic image with > 64 KiB encoded payload so `read_cache_file_in` exercises
    //    the zero-copy `AotBytes::Mmap` path, and exercise both serial and parallel decode modes
    //    (with `copy_code = true` and `copy_code = false`) plus corruption rejection.
    let mut img = Image::default();
    img.stubs = [0, 16, 32, 48, 64, 80, 96, 112, 128, 144, 160, 176, 192, 208, 224, 240, 256, 272];
    img.stub_banks = vec![0];
    let n_blocks = 128usize;
    let words_per_block = 256u32; // 128 * 256 * 4 = 128 KiB code (> 64 KiB mmap threshold)
    img.code.resize(n_blocks * words_per_block as usize, 0xD503_201F);
    for bi in 0..n_blocks {
        let code_off = crate::emu::jit::AOT_STUBS_BYTES as u32 + (bi as u32) * words_per_block * 4;
        img.blocks.push(super::format::BlockEnt {
            ip: 0x1_8000_1000 + (bi as u64) * 16,
            code_off,
            cold_off: code_off,
            words: words_per_block,
            main: words_per_block,
            guest: 4,
            host_entry: false,
            link_lo: bi as u32,
            link_n: 1,
            reloc_lo: bi as u32,
            reloc_n: 1,
            assume_lo: bi as u32,
            assume_n: 1,
        });
        img.links.push(super::format::LinkEnt {
            site_off: code_off,
            fallback_off: code_off + 4,
            cond_off: u32::MAX,
            target: 0x1_8000_1000 + (((bi + 1) % n_blocks) as u64) * 16,
        });
        img.relocs.push(super::format::RelocEnt {
            slot_off: (code_off + 8) & !7,
            kind: crate::emu::jit::RELOC_HOST_FN,
            bail: false,
            va: 0x1_8000_9000,
            src: 0,
        });
        img.assume.push((0x1_8000_9000, true));
    }
    assert!(img.valid());

    let key = AotKey {
        image_hash: [0x1234, 0x5678],
        image_base: 0x1_8000_0000,
        image_size: 0x10_0000,
        codegen_hash: 0xCAFE,
        knobs: 0,
    };
    let encoded = encode("par_decode.dll", &key, &img, 0);
    assert!(encoded.len() >= (64 << 10));

    // Write to a temporary cache directory and read back via `read_cache_file_in` (mmap path).
    let root = test_dir("mmap-par-decode");
    std::fs::create_dir_all(&root).unwrap();
    let fname = format!("par_decode.dll-{:016x}.aot", key.id());
    std::fs::write(root.join(&fname), &encoded).unwrap();
    let (_, hit) = read_cache_file_in(&root, &[], "par_decode.dll", &key);
    let (mapped, from_fb) = hit.expect("cache hit");
    assert!(!from_fb);
    #[cfg(unix)]
    assert!(mapped.is_mmap(), "files >= 64 KiB must use zero-copy mmap");
    assert_eq!(mapped.as_slice(), encoded.as_slice());

    // Parallel decode (`par_threshold = 0`) with `copy_code = true` must match serial decode.
    let (n_par, k_par, img_par, fl_par, off_par) =
        decode_with_threshold_for_test(&mapped, true, 0).expect("parallel decode (copy_code=true)");
    assert_eq!(n_par, "par_decode.dll");
    assert_eq!(k_par, key);
    assert_eq!(fl_par, 0);
    assert!(img_par.valid());
    assert_eq!(img_par.blocks.len(), n_blocks);
    assert_eq!(img_par.links.len(), n_blocks);
    assert_eq!(img_par.relocs.len(), n_blocks);
    assert_eq!(img_par.assume.len(), n_blocks);
    assert_eq!(img_par.code, img.code);

    // Parallel decode with `copy_code = false` must leave `img.code` empty while preserving
    // `code_bytes()` and exact raw slice bytes at `off_par`.
    let (_, _, img_nc, _, off_nc) = decode_with_threshold_for_test(&mapped, false, 0)
        .expect("parallel decode (copy_code=false)");
    assert_eq!(off_nc, off_par);
    assert!(img_nc.code.is_empty());
    assert_eq!(img_nc.code_bytes(), img.code_bytes());
    let raw_code = &mapped[off_nc..off_nc + img_nc.code_bytes()];
    assert_eq!(raw_code.len(), img.code.len() * 4);
    for (i, w) in img.code.iter().enumerate() {
        assert_eq!(
            u32::from_le_bytes(raw_code[i * 4..i * 4 + 4].try_into().unwrap()),
            *w
        );
    }

    // `decode_for_runtime` with `FLAG_VERIFY_PENDING` must retain `img.code` even when
    // `retain_code_if_clean == false`.
    let mut pending_buf = encoded.clone();
    assert!(set_flags(&mut pending_buf, super::format::FLAG_VERIFY_PENDING));
    let (_, _, img_pend, fl_pend, _) =
        decode_for_runtime(&pending_buf, false).expect("decode_for_runtime pending");
    assert_eq!(fl_pend, super::format::FLAG_VERIFY_PENDING);
    assert_eq!(img_pend.code.len(), img.code.len());

    // 1-bit corruption in checksum or payload must be rejected in both serial and parallel paths.
    let mut bad_sum = encoded.clone();
    let last = bad_sum.len() - 1;
    bad_sum[last] ^= 1;
    assert!(decode_with_threshold_for_test(&bad_sum, true, 0).is_none());
    assert!(decode_with_threshold_for_test(&bad_sum, false, usize::MAX).is_none());

    let mut bad_block_img = Image::default();
    bad_block_img.stubs = img.stubs;
    bad_block_img.stub_banks = vec![0];
    bad_block_img.code = img.code.clone();
    bad_block_img.blocks = img.blocks.clone();
    bad_block_img.links = img.links.clone();
    bad_block_img.relocs = img.relocs.clone();
    bad_block_img.assume = img.assume.clone();
    bad_block_img.blocks[64].code_off = 3; // unaligned & inside stub header -> structurally invalid
    let bad_struct = encode("par_decode.dll", &key, &bad_block_img, 0);
    assert!(decode_with_threshold_for_test(&bad_struct, true, 0).is_none());
    assert!(decode_with_threshold_for_test(&bad_struct, false, usize::MAX).is_none());

    drop(mapped);
    let _ = std::fs::remove_dir_all(&root);
}

/// Delay-import `FF 25` thunks (`DataDirectory[13]`) must never be dereferenced by
/// `resolve_host_callable`: callers bake `assume(thunk_va, false)` which stays valid both
/// before and after `__delayLoadHelper2` binds the slot to a native host function, avoiding
/// spurious `revalidate_dir` kills. Non-delay IAT `FF 25` thunks continue resolving normally.
#[test]
fn aot_delay_import_thunk_does_not_kill_caller_on_resolution() {
    extern "C" fn dummy_host_fn() -> u64 {
        0x1234
    }

    let prev_base = crate::exe::base();
    let prev_pref = crate::exe::preferred_base();
    let prev_size = crate::exe::image_size();

    let mut pe = TestMappedBuf::alloc(0x8000, 0x2_4200_0000);
    let base = pe.base();
    let pe_len = pe.len;
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x3000, 0x4000, 0x3000, None, None);

    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    let w64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());

    // DataDirectory[13] (Delay Import Descriptor) at 0x4200 (2 entries: 1 descriptor + null).
    let opt = 0x58;
    w32(buf, opt + 112 + 13 * 8, 0x4200);
    w32(buf, opt + 112 + 13 * 8 + 4, 64);
    // Descriptor 0: grAttrs=1 (RVA), rvaDLLName=0x4280, rvaIAT=0x4300.
    w32(buf, 0x4200, 1);
    w32(buf, 0x4204, 0x4280);
    w32(buf, 0x420C, 0x4300);
    buf[0x4280..0x4289].copy_from_slice(b"delay.dll");

    // Delay IAT slot @ 0x4300 initially points to lazy guest stub @ 0x1200 (null-terminated @ 0x4308).
    let delay_slot_va = base64 + 0x4300;
    let lazy_stub_va = base64 + 0x1200;
    w64(buf, 0x4300, lazy_stub_va);
    w64(buf, 0x4308, 0);
    buf[0x1200..0x1206].copy_from_slice(&[0xB8, 7, 0, 0, 0, 0xC3]);

    // Regular (non-delay) IAT slot @ 0x4340 points to registered native host VA.
    let reg_slot_va = base64 + 0x4340;
    let host_va: u64 = 0x0000_0007_7710_0100;
    let host_ptr = dummy_host_fn as *const () as usize;
    crate::exe::register_native_va(host_va, host_ptr);
    w64(buf, 0x4340, host_va);

    // Delay FF 25 thunk @ 0x1100 -> [0x4300]; regular FF 25 thunk @ 0x1120 -> [0x4340].
    let delay_thunk_va = base64 + 0x1100;
    let reg_thunk_va = base64 + 0x1120;
    let d_disp = (delay_slot_va as i64 - (delay_thunk_va + 6) as i64) as i32;
    buf[0x1100..0x1102].copy_from_slice(&[0xFF, 0x25]);
    buf[0x1102..0x1106].copy_from_slice(&d_disp.to_le_bytes());
    let r_disp = (reg_slot_va as i64 - (reg_thunk_va + 6) as i64) as i32;
    buf[0x1120..0x1122].copy_from_slice(&[0xFF, 0x25]);
    buf[0x1122..0x1126].copy_from_slice(&r_disp.to_le_bytes());

    // Caller @ 0x1000: `call delay_thunk_va; ret`.
    let caller_va = base64 + 0x1000;
    let call_rel = (delay_thunk_va as i64 - (caller_va + 5) as i64) as i32;
    buf[0x1000] = 0xE8;
    buf[0x1001..0x1005].copy_from_slice(&call_rel.to_le_bytes());
    buf[0x1005] = 0xC3;

    crate::exe::set_preferred_base(base64, pe_len as u64);
    crate::exe::set_base(base);

    assert!(crate::exe::is_delay_import_iat_slot(delay_slot_va as usize));
    assert!(!crate::exe::is_delay_import_iat_slot(reg_slot_va as usize));
    assert_eq!(crate::emu::resolve_host_callable(delay_thunk_va), None);
    assert_eq!(crate::emu::resolve_host_callable(reg_thunk_va), Some(host_ptr));

    // Install AOT blocks for caller + delay thunk, then simulate delay-load resolution writing
    // `host_va` into the delay IAT slot and bumping `VA_GEN`.
    let (live, _, _) = unsafe { test_install(&[caller_va, delay_thunk_va], || {}) };
    assert_eq!(live, 2);

    // Mutate delay-import IAT slot to the resolved native host VA and trigger revalidation.
    w64(buf, 0x4300, host_va);
    let extra_va: u64 = 0x0000_0007_7710_0200;
    crate::exe::register_native_va(extra_va, host_ptr);
    revalidate(crate::exe::va_gen());
    assert_eq!(
        crate::emu::resolve_host_callable(delay_thunk_va),
        None,
        "resolved delay-import thunk must remain non-host-callable so callers are never killed"
    );
    assert!(
        find(caller_va).is_some(),
        "caller of resolved delay-import thunk must remain alive in AOT after revalidation"
    );
    assert!(
        find(delay_thunk_va).is_some(),
        "delay-import thunk block must remain alive in AOT after revalidation"
    );

    TEST_AOT.with(|c| c.set(false));
    teardown_test_modules(&["test"]);
    crate::exe::unregister_native_va(extra_va);
    crate::exe::unregister_native_va(host_va);
    crate::exe::set_preferred_base(prev_pref, prev_size);
    crate::exe::set_base(prev_base);
}

/// `.pdata`-gap discovery finds contiguous 5-byte `E9 rel32` ILT thunk tables (`>= 4` valid
/// entries) and `0xCC`-delimited short jump trampolines (`1..=4` clean instructions ending in
/// `E9 rel32`), while rejecting short `< 4` `E9` runs and non-code data between `0xCC` pads.
#[test]
fn aot_discover_pdata_gap_e9_thunks_and_int3_trampolines() {
    let mut pe = TestMappedBuf::alloc(0x8000, 0x2_4210_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x3000, 0x4000, 0x3000, None, Some((0x4400, 24)));

    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    // Two `.pdata` functions: [0x1000..0x1040) and [0x2000..0x2040), leaving a gap [0x1040..0x2000).
    w32(buf, 0x4400, 0x1000);
    w32(buf, 0x4404, 0x1040);
    w32(buf, 0x4408, 0x4500);
    w32(buf, 0x440C, 0x2000);
    w32(buf, 0x4410, 0x2040);
    w32(buf, 0x4414, 0x4500);
    buf[0x4500] = 0x01;
    buf[0x1000..0x1006].copy_from_slice(&[0xB8, 1, 0, 0, 0, 0xC3]);
    buf[0x2000..0x2006].copy_from_slice(&[0xB8, 2, 0, 0, 0, 0xC3]);

    // 1. Contiguous 5-entry `E9 rel32` ILT thunk table at 0x1100..0x1119 targeting 0x2000.
    let e9_base: usize = 0x1100;
    for k in 0..5usize {
        let rva = e9_base + k * 5;
        let rel = (0x2000i64 - (rva as i64 + 5)) as i32;
        buf[rva] = 0xE9;
        buf[rva + 1..rva + 5].copy_from_slice(&rel.to_le_bytes());
    }

    // 2. Short 3-entry `E9` run at 0x1200 (below threshold of 4, surrounded by 0x00, not 0xCC).
    for k in 0..3usize {
        let rva = 0x1200 + k * 5;
        let rel = (0x2000i64 - (rva as i64 + 5)) as i32;
        buf[rva] = 0xE9;
        buf[rva + 1..rva + 5].copy_from_slice(&rel.to_le_bytes());
    }

    // 3. `0xCC`-delimited 12-byte dispatch trampolines at 0x1414 and 0x1434 (4-byte aligned,
    //    NOT 16-byte aligned, matching embedded builtin trampolines):
    //    `mov rbx, [r13 + 0x1690]; jmp 0x2000`
    buf[0x1400..0x1460].fill(0xCC);
    for &rva in &[0x1414usize, 0x1434usize] {
        buf[rva..rva + 7].copy_from_slice(&[0x49, 0x8B, 0x9D, 0x90, 0x16, 0x00, 0x00]);
        let rel = (0x2000i64 - (rva as i64 + 12)) as i32;
        buf[rva + 7] = 0xE9;
        buf[rva + 8..rva + 12].copy_from_slice(&rel.to_le_bytes());
    }

    // 4. Negative case: `0xCC`-padded random data containing `0xE9` that does NOT decode cleanly
    //    to the exact `0xE9` terminator (0x0F 0x0B = ud2 before `E9`).
    buf[0x1500..0x1530].fill(0xCC);
    buf[0x1510..0x1512].copy_from_slice(&[0x0F, 0x0B]); // ud2
    let bad_rel = (0x2000i64 - (0x1510i64 + 7)) as i32;
    buf[0x1512] = 0xE9;
    buf[0x1513..0x1517].copy_from_slice(&bad_rel.to_le_bytes());

    let roots = unsafe { discover_pe_roots(base, pe.len, 0) };
    for k in 0..5u32 {
        let rva = e9_base as u32 + k * 5;
        assert!(roots.contains(&rva), "missing gap E9 thunk root {rva:#x}");
    }
    assert!(!roots.contains(&0x1200), "short 3-entry E9 run without 0xCC pad must not be seeded");
    assert!(roots.contains(&0x1414), "missing 0xCC-delimited trampoline root 0x1414");
    assert!(roots.contains(&0x1434), "missing 0xCC-delimited trampoline root 0x1434");
    assert!(!roots.contains(&0x1510), "ud2 + E9 junk island must be rejected");
}

/// Static CFG closure discovers:
/// 1. Split-constant register-indirect jumps (`lea rax, [rip+A]; lea rax, [rax+B]; jmp rax`);
/// 2. Intra-function `LEA reg, [rip + disp32]` continuations (`lea rax, [rip+disp]; ret; <cont>`);
/// 3. Standalone 1-insn `jmp reg` continuations inside a `.pdata` range (`call helper; jmp rax; <cont>`).
#[test]
fn aot_discover_const_indirect_jmp_intra_lea_and_call_jmp_reg_continuation() {
    let mut pe = TestMappedBuf::alloc(0x8000, 0x2_4220_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x3000, 0x4000, 0x3000, None, Some((0x4400, 36)));

    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    // Three `.pdata` functions: [0x1000..0x1100), [0x1200..0x1300), [0x1400..0x1500).
    for (i, (s, e)) in [(0x1000u32, 0x1100u32), (0x1200, 0x1300), (0x1400, 0x1500)]
        .iter()
        .enumerate()
    {
        w32(buf, 0x4400 + i * 12, *s);
        w32(buf, 0x4400 + i * 12 + 4, *e);
        w32(buf, 0x4400 + i * 12 + 8, 0x4500);
    }
    buf[0x4500] = 0x01;

    // 1. Function 0x1000: split-constant `lea rax, [rip + (0x1080 - 0x40)]; lea rax, [rax + 0x40]; jmp rax`
    //    -> targets 0x1080.
    let mut c1 = Vec::new();
    emit_lea_rip(&mut c1, base64 + 0x1000, 0 /* rax */, base64 + 0x1040);
    c1.extend_from_slice(&[0x48, 0x8D, 0x40, 0x40]); // lea rax, [rax + 0x40]
    c1.extend_from_slice(&[0xFF, 0xE0]); // jmp rax
    buf[0x1000..0x1000 + c1.len()].copy_from_slice(&c1);
    buf[0x1080..0x1086].copy_from_slice(&[0xB8, 0x11, 0, 0, 0, 0xC3]);

    // 2. Function 0x1200: `lea rax, [rip + 1]; ret; mov eax, 0x22; ret`
    //    Continuation sits at 0x1208 immediately after `0xC3` (`ret`) inside the same `.pdata` fn.
    let mut c2 = Vec::new();
    emit_lea_rip(&mut c2, base64 + 0x1200, 0 /* rax */, base64 + 0x1208);
    c2.push(0xC3); // ret (at 0x1207)
    assert_eq!(c2.len(), 8);
    c2.extend_from_slice(&[0xB8, 0x22, 0, 0, 0, 0xC3]); // continuation at 0x1208
    buf[0x1200..0x1200 + c2.len()].copy_from_slice(&c2);

    // 3. Function 0x1400: `call 0x1480; jmp rax; nop; mov eax, 0x33; ret`
    //    Continuation sits at 0x1407 right after the 1-insn `jmp rax` block at 0x1405.
    let mut c3 = Vec::new();
    let call_rel = (0x1480i64 - 0x1405i64) as i32;
    c3.push(0xE8);
    c3.extend_from_slice(&call_rel.to_le_bytes());
    c3.extend_from_slice(&[0xFF, 0xE0]); // jmp rax (1-insn block @ 0x1405)
    c3.extend_from_slice(&[0x90, 0xB8, 0x33, 0, 0, 0, 0xC3]); // continuation @ 0x1407
    buf[0x1400..0x1400 + c3.len()].copy_from_slice(&c3);
    buf[0x1480..0x1481].copy_from_slice(&[0xC3]); // dummy helper

    let mut bc = Box::new(BlockCache::new());
    let (ips, _) = unsafe { discover(&mut *bc, base, pe.len, &[0x1000, 0x1200, 0x1400], 8) };
    assert!(
        ips.contains(&(base64 + 0x1080)),
        "missing split-constant `jmp rax` target 0x1080"
    );
    assert!(
        ips.contains(&(base64 + 0x1208)),
        "missing intra-function `lea [rip+disp]` continuation 0x1208"
    );
    assert!(
        ips.contains(&(base64 + 0x1407)),
        "missing `call; jmp rax` continuation 0x1407"
    );
}

/// Many already-cached replayed callbacks must NOT dilute a small number of real uncached
/// `profile/*.tsv` misses below `bg_job`'s rebuild threshold.
#[test]
fn aot_bg_job_not_diluted_by_cached_replayed_callbacks() {
    use super::callbacks::{clear_runtime_callbacks_for_test, flush_runtime_callbacks};

    let dir = test_dir("bg-no-dilution");
    let prev_aot_dir = std::env::var_os("PORT_AOT_DIR");
    let prev_aw2_dir = std::env::var_os("AW2_DLL_AOT_DIR");
    std::env::set_var("PORT_AOT_DIR", &dir);
    std::env::remove_var("AW2_DLL_AOT_DIR");
    clear_runtime_callbacks_for_test();

    let mut pe = TestMappedBuf::alloc(0x4000, 0x2_4230_0000);
    let base = pe.base();
    let base64 = base as u64;
    let buf = pe.as_slice_mut();
    init_synth_pe(buf, base64, 0x1000, 0x1000, 0x2000, 0x3000, 0x1000, None, None);

    // Populate 64 already-cached callback blocks at 0x1000 + i*0x10, plus 2 uncached misses
    // at 0x1800 and 0x1810.
    let mut loaded_ips = Vec::with_capacity(64);
    for i in 0..64u32 {
        let rva = 0x1000 + i * 0x10;
        buf[rva as usize..rva as usize + 6].copy_from_slice(&[0xB8, i as u8, 0, 0, 0, 0xC3]);
        loaded_ips.push(base64 + rva as u64);
    }
    buf[0x1800..0x1806].copy_from_slice(&[0xB8, 99, 0, 0, 0, 0xC3]);
    buf[0x1810..0x1816].copy_from_slice(&[0xB8, 100, 0, 0, 0, 0xC3]);

    let mod_name = "bg_no_dilution_test.dll";
    module_mapped(mod_name, base, pe.len);
    let key = unsafe { module_key(base, pe.len) };

    // Persist 64 already-cached callbacks into `callbacks/*.tsv`.
    for &ip in &loaded_ips {
        assert!(record_runtime_callback(ip, CallbackKind::GenericCallback));
    }
    flush_runtime_callbacks();

    // Without any uncached profile misses, all 64 callbacks are already in `loaded_ips` -> None.
    assert!(bg_job(mod_name, base, pe.len, key, Some(&loaded_ips)).is_none());

    // Now persist 2 uncached AOT misses into `profile/<mod>-<hash>.tsv`. Together with 64 cached
    // callbacks, diluted ratio would be 2/66 = 3% (< 10%), but separated ratio is 2/2 = 100% -> Some.
    let pfile = super::format::profile_file(mod_name, &key.image_hash);
    std::fs::create_dir_all(pfile.parent().unwrap()).unwrap();
    std::fs::write(&pfile, "0x1800\t1\n0x1810\t1\n").unwrap();

    let job = bg_job(mod_name, base, pe.len, key, Some(&loaded_ips));
    assert!(
        job.is_some(),
        "2 uncached profile misses must schedule a background rebuild even with 64 cached callbacks"
    );

    if let Ok(mut m) = MAPPED.lock() {
        m.retain(|x| x.name != mod_name);
    }
    clear_runtime_callbacks_for_test();
    match prev_aot_dir {
        Some(v) => std::env::set_var("PORT_AOT_DIR", v),
        None => std::env::remove_var("PORT_AOT_DIR"),
    }
    match prev_aw2_dir {
        Some(v) => std::env::set_var("AW2_DLL_AOT_DIR", v),
        None => std::env::remove_var("AW2_DLL_AOT_DIR"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn aot_layout_rebases_hot_entries_retains_fallbacks_and_replays() {
    use crate::emu::{jit::JitCache, Cpu};
    let mut pe = TestMappedBuf::alloc(0x4000, 0x2_3588_0000);
    let base = pe.base();
    let root = base as u64 + 0x1000;
    let buf = pe.as_slice_mut();
    init_synth_pe(
        buf,
        base as u64,
        0x1000,
        0x1000,
        0x50,
        0x2000,
        0x1000,
        None,
        None,
    );
    // Interleave two paths. The small text extent leaves too little room
    // for speculative decoding, so this isolates layout from tail cloning.
    // Both final jumps leave the batch. An independently callable middle
    // block and an unaligned read exercise the layout and conservative loads.
    for (off, bytes) in [
        (0x1000, &[0x31, 0xc0, 0x03, 0x01, 0xeb, 0x1a][..]), // xor eax,eax / add eax,[rcx] / jmp +0x20
        (0x1010, &[0x31, 0xc0, 0x03, 0x41, 4, 0xeb, 0x19][..]), // xor eax,eax / add eax,[rcx+4] / jmp +0x30
        (0x1020, &[0x83, 0xc0, 9, 0xeb, 0x1b][..]), // add eax,9 / jmp +0x40
        (0x1030, &[0x83, 0xc0, 11, 0xeb, 0x0b][..]), // add eax,11 / jmp +0x40
    ] {
        buf[off..off + bytes.len()].copy_from_slice(bytes);
    }
    buf[0x1040] = 0xcc;
    let ips = [root, root + 16, root + 32, root + 48];
    let name = "hot-order-test.dll";
    let key = unsafe { module_key(base, 0x4000) };
    let build = |on, workers, spans| {
        jit::test_set_knobs(jit::TestKnobs {
            aot_opt: Some(on),
            backend: Some(15),
            ..jit::TestKnobs::NONE
        });
        let mut pool = WorkerCaches::new();
        pool.text = unsafe { region_text(base, 0x4000) };
        unsafe {
            super::builder::build_image_with_threads_pcmap(
                &mut pool,
                &ips,
                BUILD_VBASE,
                super::format::AOT_BANK_SPAN,
                MAX_CODE,
                workers,
                None,
                spans,
            )
            .unwrap()
        }
    };
    let baseline = build(false, 1, false).0;
    let (image, spans) = build(true, 1, true);
    assert_eq!(baseline.code_bytes(), image.code_bytes());
    assert_eq!(image.opt.joins, 0);
    assert!(image.valid() && image.blocks_sorted);
    assert_eq!(image.scheduled_edges, 2);
    assert!(image.blocks[1].code_off > image.blocks[2].code_off);
    assert_eq!(spans.iter().map(|s| s.0).collect::<Vec<_>>(), ips);
    let bytes = encode(name, &key, &image, 0);
    for n in [1, 2, 4] {
        for map in [false, true] {
            let (next, next_spans) = build(true, n, map);
            assert_eq!(encode(name, &key, &next, 0), bytes);
            if map {
                assert_eq!(spans, next_spans);
            }
        }
    }
    let (_, _, image, _) = decode(&bytes).unwrap();
    for (i, b) in image.blocks.iter().enumerate() {
        assert_eq!(b.ip, ips[i]);
        for w in 0..b.main {
            let off = b.code_off + w * 4;
            assert_eq!(image.block_at_offset(off.into()), Some((b.ip, w * 4)));
        }
        for w in 0..b.words - b.main {
            let off = b.cold_off + w * 4;
            assert_eq!(
                image.block_at_offset(off.into()),
                Some((b.ip, 0x8000_0000 | w * 4))
            );
        }
    }
    assert_eq!(image.block_at_offset(0), None);
    assert_eq!(
        image.block_at_offset((image.code_bytes() + AOT_STUBS_BYTES) as u64),
        None
    );
    let mut batch = unsafe { VerifyAotBatch::build(&ips, 1) }.unwrap();
    let mut cache = JitCache::new();
    let mut blocks = Box::new(BlockCache::new());
    let inputs = [0u8, 13, 0, 0, 0, 37, 0, 0, 0];
    let mut run = |batch: &VerifyAotBatch, i: usize| {
        let (enter, code) = batch.block_entry(ips[i]).unwrap();
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = ips[i];
        cpu.gpr[0] = 100;
        cpu.gpr[1] = inputs.as_ptr() as u64 + 1;
        unsafe { cache.run_code_for_verify(&mut cpu, &mut *blocks, Some(enter), code, 128) };
        (cpu.rip, cpu.gpr[0])
    };
    assert_eq!(run(&batch, 0), (root + 32, 13));
    assert_eq!(run(&batch, 1), (root + 48, 37));
    assert_eq!(unsafe { batch.apply_intra_links() }, (2, 2, 0));
    for (i, value) in [22, 48, 109, 111].into_iter().enumerate() {
        assert_eq!(run(&batch, i), (root + 64, value));
    }

    // Repeat with production linking. Invalidate and revive one target,
    // checking that the independent chain keeps its own linked NOP.
    TEST_AOT.with(|c| c.set(true));
    TEST_VERIFY.with(|c| c.set(Some(1)));
    let installed = unsafe { install_image(name, base, 0x4000, image, Verify::All, true) }.unwrap();
    assert_eq!(
        (installed.live, installed.verified, installed.mismatches),
        (4, 4, 0)
    );
    let is_nop = |i: usize| {
        let Some((code, _)) = find(ips[i]) else {
            return false;
        };
        let pos = (baseline.blocks[i].main - 1) as usize;
        unsafe { (code as *const u32).add(pos).read() == 0xd503_201f }
    };
    assert!(is_nop(0) && is_nop(1));
    crate::exe::register_native_va(ips[2], win32_rt::msvcrt::memset as *const () as usize);
    revalidate(crate::exe::va_gen());
    let independent = !is_nop(0) && is_nop(1);
    crate::exe::unregister_native_va(ips[2]);
    revalidate(crate::exe::va_gen());
    let revived = is_nop(0) && is_nop(1);
    test_uninstall();
    TEST_VERIFY.with(|c| c.set(None));
    jit::test_set_knobs(jit::TestKnobs::NONE);
    assert!(independent && revived);
}

#[test]
fn aot_parallel_stream_stops_at_code_limit_and_keeps_order() {
    // More batches than the workers can buffer, including empty batches.
    // A tiny limit must stop senders even when later batches are in flight.
    let mut pe = TestMappedBuf::alloc(0x4_4000, 0x2_35a0_0000);
    let base = pe.base();
    let size = pe.len;
    let buf = pe.as_slice_mut();
    init_synth_pe(
        buf,
        base as u64,
        0x1000,
        0x1000,
        0x4_0000,
        0x4_1000,
        0x1000,
        None,
        None,
    );
    let ips: Vec<_> = (0..16_384)
        .map(|i| {
            let off = 0x1000 + i * 16;
            if i / 256 % 3 == 1 {
                buf[off] = 0xcc; // unsupported translated prefix
            } else {
                buf[off] = 0xb8; // mov eax, i / ret
                buf[off + 1..off + 5].copy_from_slice(&(i as u32).to_le_bytes());
                buf[off + 5] = 0xc3;
            }
            (base + off) as u64
        })
        .collect();
    let key = unsafe { module_key(base, size) };
    let mut pool = WorkerCaches::new();
    for limit in [AOT_STUBS_BYTES + 4096, MAX_CODE] {
        let mut build = |workers, map| unsafe {
            super::builder::build_image_with_threads_pcmap(
                &mut pool,
                &ips,
                BUILD_VBASE,
                super::format::AOT_BANK_SPAN,
                limit,
                workers,
                None,
                map,
            )
            .unwrap()
        };
        let (serial, spans) = build(1, true);
        assert!(serial.valid() && !serial.blocks.is_empty() && serial.blocks_sorted);
        assert_eq!(serial.blocks.len(), spans.len());
        if limit != MAX_CODE {
            assert!(serial.blocks.len() < 256);
            assert!(serial.code_bytes() + AOT_STUBS_BYTES <= limit);
        } else {
            assert!(serial.blocks.len() > 8192 && serial.blocks.len() < ips.len());
        }
        let expected = encode("ordered.dll", &key, &serial, 0);
        for (workers, map) in [(1, false), (2, false), (4, true), (8, false)] {
            let (next, other_spans) = build(workers, map);
            assert_eq!(next.blocks.len(), serial.blocks.len());
            assert!(encode("ordered.dll", &key, &next, 0) == expected);
            if map {
                assert!(other_spans == spans);
            } else {
                assert!(other_spans.is_empty());
            }
        }
    }
}

#[test]
fn private_atomic_range_is_bound_to_the_optimized_image_hash() {
    let mut buf = vec![0u8; 0x4000];
    let base = buf.as_ptr() as usize;
    init_synth_pe(&mut buf, base as u64, 0x1000, 0x1000, 0x1000, 0x2000, 0x1000, None, None);
    let data = 0x58 + 240 + 40;
    let write = |buf: &mut [u8], off: usize, value: u32| {
        buf[off..off + 4].copy_from_slice(&value.to_le_bytes());
    };
    let saved = jit::test_knobs();
    let enabled = |on| jit::test_set_knobs(jit::TestKnobs { aot_opt: Some(on), ..saved });
    let range = || unsafe { super::format::region_ram(base, 0x4000) };
    let matches = |digest| unsafe { super::format::matches_static_image(base, 0x4000, digest) };
    write(&mut buf, data + 36, 0x4000_0040);
    enabled(true);
    assert!(range().is_none());
    let legacy = unsafe { module_key(base, 0x4000) }.image_hash;
    write(&mut buf, data + 36, 0xc000_0040);
    assert_eq!(range(), Some((base + 0x2000, base + 0x3000)));
    let digest = unsafe { module_key(base, 0x4000) }.image_hash;
    assert_ne!(digest, legacy);
    assert!(matches(legacy), "legacy code uses no private data guard");
    buf[0x2200] ^= 0x5a;
    assert!(matches(digest), "mutable contents do not affect the range key");
    enabled(false);
    assert!(range().is_none());
    assert!(matches(digest));
    enabled(true);
    for flags in [
        0x4000_0040, // read-only
        0x8000_0040, // write-only
        0xe000_0040, // executable
        0xc200_0040, // discardable
        0xc400_0040, // non-cacheable
        0xd000_0040, // shared
    ] {
        write(&mut buf, data + 36, flags);
        assert!(range().is_none());
        assert!(!matches(digest));
    }
    write(&mut buf, data + 36, 0xc000_0040);
    let opt = 0x58;
    for (off, invalid, initial) in [
        (opt + 60, 0x2010, 0x400), // candidate overlaps PE headers
        (opt + 60, 0x80, 0x400),   // section table outside headers
        (opt + 108, 17, 16),       // directories extend into section table
    ] {
        write(&mut buf, off, invalid);
        assert!(range().is_none());
        assert!(!matches(digest));
        write(&mut buf, off, initial);
    }
    // Malformed load config and non-null VolatileMetadataPointer both
    // disable prediction, even if the volatile table cannot be parsed.
    let dir = opt + 112 + 10 * 8;
    let lc = 0x3011;
    write(&mut buf, dir, lc as u32);
    write(&mut buf, dir + 4, 0x108);
    write(&mut buf, lc, 0x108);
    assert!(matches(digest));
    for (off, invalid, initial) in [
        (dir, 0, lc as u32),
        (dir, 0x3ffc, lc as u32),
        (dir + 4, 0x107, 0x108),
        (lc, 0, 0x108),
        (lc, 0x104, 0x108),
        (lc + 0x100, 1, 0),
        (lc + 0x104, 1, 0),
    ] {
        write(&mut buf, off, invalid);
        assert!(range().is_none());
        assert!(!matches(digest));
        write(&mut buf, off, initial);
    }
    assert!(matches(digest));
    write(&mut buf, dir, 0);
    write(&mut buf, dir + 4, 0);
    write(&mut buf, data + 8, 0x800);
    assert!(!matches(digest));
    write(&mut buf, data + 12, 0x1fff);
    assert!(range().is_none());
    jit::test_set_knobs(saved);
}
