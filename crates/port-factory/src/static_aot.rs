//! Shared checks for the static ARM64 objects linked into Apple app executables.

use anyhow::{ensure, Context, Result};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

// The options in the loader's build script do not propagate via a .a archive.
#[path = "../../port-loader/src/builtin_image/apple_link.rs"]
pub(crate) mod builtin_link;

pub(crate) const PLIST_KEY: &str = "PortStaticAOTModules";

/// High 64 KiB-aligned guest EXE base used when linking large relocatable
/// macOS static-AOT runners whose Mach-O image (plus PIE ASLR slide) can
/// overlap the default `0x140000000` Windows x64 base.
pub(crate) const HIGH_MACOS_EXE_BASE: &str = "0x8140000000";

const HIGH_MACOS_EXE_MIN_IMAGE_BYTES: u32 = 32 * 1024 * 1024;
const LOW_WINDOWS_EXE_BASE_LIMIT: u64 = 0x1_8000_0000;

/// Return [`HIGH_MACOS_EXE_BASE`] when `primary` is a large, low-based,
/// fully DIR64-relocatable PE32+ executable matching `port-loader`'s
/// `validate_static_exe` contract. Fails open (`None`) on read/parse errors so
/// `port-loader` falls back to its default preferred base.
pub(crate) fn preferred_macos_exe_base(primary: &Path) -> Option<&'static str> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let file = fs::File::open(primary).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        let len = usize::try_from(meta.len()).ok()?;
        if len == 0 || len > isize::MAX as usize {
            return None;
        }
        // SAFETY: read-only private mapping over an open regular file descriptor; unmapped on drop.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr != libc::MAP_FAILED {
            struct Unmap(*mut libc::c_void, usize);
            impl Drop for Unmap {
                fn drop(&mut self) {
                    unsafe {
                        libc::munmap(self.0, self.1);
                    }
                }
            }
            let _guard = Unmap(ptr, len);
            let data = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) };
            let pe = pe_image::Pe::parse(data).ok()?;
            return preferred_macos_exe_base_for_pe(&pe);
        }
    }
    let data = fs::read(primary).ok()?;
    let pe = pe_image::Pe::parse(&data).ok()?;
    preferred_macos_exe_base_for_pe(&pe)
}

fn preferred_macos_exe_base_for_pe(pe: &pe_image::Pe<'_>) -> Option<&'static str> {
    use pe_image::consts::{IMAGE_DLLCHARACTERISTICS_DYNAMIC_BASE, IMAGE_REL_BASED_DIR64};
    const LARGE_ADDRESS_AWARE: u16 = 0x0020;

    let h = &pe.headers;
    if h.is_dll()
        || h.size_of_image < HIGH_MACOS_EXE_MIN_IMAGE_BYTES
        || h.image_base >= LOW_WINDOWS_EXE_BASE_LIMIT
        || h.relocs_stripped()
        || h.characteristics & LARGE_ADDRESS_AWARE == 0
        || h.dll_characteristics & IMAGE_DLLCHARACTERISTICS_DYNAMIC_BASE == 0
    {
        return None;
    }
    let mut saw_any = false;
    let all_dir64 = pe
        .try_for_each_relocation(|r| {
            saw_any = true;
            r.kind == IMAGE_REL_BASED_DIR64
        })
        .ok()?;
    if saw_any && all_dir64 {
        Some(HIGH_MACOS_EXE_BASE)
    } else {
        None
    }
}

/// Use a fresh staging directory for every emission. A dependency alone cannot
/// stand in for a missing primary executable, even if the compiler exited 0.
pub(crate) fn emitted_objects(dir: &Path, primary: &Path) -> Result<Vec<PathBuf>> {
    let stem: String = primary
        .file_name()
        .and_then(|s| s.to_str())
        .context("missing primary executable name")?
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let required = format!("{stem}.aot.o");
    let mut found = false;
    let mut objects = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|s| s.ends_with(".aot.o")) else {
            continue;
        };
        ensure!(
            entry.file_type()?.is_file() && entry.metadata()?.len() > 0,
            "invalid static AOT object {name}"
        );
        found |= name.eq_ignore_ascii_case(&required);
        objects.push(entry.path());
    }
    ensure!(found, "static AOT produced no object for {stem}");
    objects.sort();
    Ok(objects)
}

fn module_ids(text: &str) -> Result<BTreeSet<String>> {
    let mut descriptors = BTreeSet::new();
    let mut initializers = BTreeSet::new();
    for line in text.lines() {
        let Some(symbol) = line.split_whitespace().last() else {
            continue;
        };
        if let Some(id) = symbol.strip_prefix("_port_static_aot_desc_") {
            ensure!(
                !id.is_empty() && descriptors.insert(id),
                "duplicate or empty static AOT descriptor"
            );
        } else if let Some(id) = symbol.strip_prefix("_port_static_aot_init_") {
            ensure!(
                !id.is_empty() && initializers.insert(id),
                "duplicate or empty static AOT initializer"
            );
        }
    }
    ensure!(
        descriptors == initializers,
        "unpaired static AOT descriptors and initializers"
    );
    Ok(descriptors.into_iter().map(str::to_owned).collect())
}

pub(crate) fn linked_modules(exe: &Path) -> Result<usize> {
    Ok(linked_module_ids(exe)?.len())
}

pub(crate) fn linked_module_ids(exe: &Path) -> Result<BTreeSet<String>> {
    let out = Command::new("xcrun")
        .args(["nm", "-gU", "-arch", "arm64"])
        .arg(exe)
        .output()
        .context("inspecting linked ARM64 modules with nm")?;
    ensure!(
        out.status.success(),
        "nm failed for {}: {}",
        exe.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    module_ids(&String::from_utf8_lossy(&out.stdout))
}

pub(crate) fn check_count(actual: usize, expected: usize) -> Result<()> {
    ensure!(
        expected > 0 && actual == expected,
        "expected {expected} static AOT modules, found {actual}"
    );
    Ok(())
}

pub(crate) fn mark_plist(plist: &str, count: usize) -> String {
    let tag = format!("<dict>\n    <key>{PLIST_KEY}</key>\n    <string>{count}</string>");
    plist.replacen("<dict>", &tag, 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle_common::TempDirGuard;

    #[test]
    fn primary_object_is_required_even_when_dependencies_link() {
        let stage = TempDirGuard::create_unique("static-aot-objects").unwrap();
        let root = stage.path();
        let exe = Path::new("Bin/Test App.EXE");
        fs::write(root.join("dep.dll.aot.o"), b"dep").unwrap();
        fs::write(root.join("unrelated.o"), b"extra").unwrap();
        assert!(emitted_objects(root, exe).is_err());
        let main = root.join("test_app.exe.aot.o");
        fs::write(&main, []).unwrap();
        assert!(emitted_objects(root, exe).is_err());
        fs::write(&main, b"exe").unwrap();
        assert_eq!(
            emitted_objects(root, exe).unwrap(),
            [root.join("dep.dll.aot.o"), main]
        );
    }

    #[test]
    fn signed_inventory_requires_matching_descriptor_and_initializer() {
        let pair = "123 S _port_static_aot_desc_a\n456 T _port_static_aot_init_a\n";
        assert_eq!(module_ids(pair).unwrap().len(), 1);
        assert!(module_ids(&pair.replace("init_a", "init_b")).is_err());
        assert!(module_ids(&pair.repeat(2)).is_err());
        assert!(check_count(0, 0).is_err());
        assert!(check_count(1, 2).is_err());
        let plist = mark_plist("<plist><dict><dict></dict></dict></plist>", 2);
        assert_eq!(
            crate::bundle_common::extract_plist_string(&plist, PLIST_KEY).as_deref(),
            Some("2")
        );
    }

    #[test]
    fn high_macos_exe_base_selects_only_large_dir64_relocatable_exes() {
        let make = |base: u64, size: u32, chars: u16, dll_chars: u16, reloc_entry: Option<u16>| {
            const PE_OFF: usize = 0x80;
            const OPT_OFF: usize = PE_OFF + 24;
            const OPT_SZ: usize = 112 + 16 * 8;
            const SEC_OFF: usize = OPT_OFF + OPT_SZ;
            const RAW_OFF: usize = 0x200;
            let mut img = vec![0u8; 0x400];
            img[0..2].copy_from_slice(b"MZ");
            img[0x3c..0x40].copy_from_slice(&(PE_OFF as u32).to_le_bytes());
            img[PE_OFF..PE_OFF + 4].copy_from_slice(b"PE\0\0");
            img[PE_OFF + 4..PE_OFF + 6].copy_from_slice(&0x8664u16.to_le_bytes());
            img[PE_OFF + 6..PE_OFF + 8].copy_from_slice(&1u16.to_le_bytes());
            img[PE_OFF + 20..PE_OFF + 22].copy_from_slice(&(OPT_SZ as u16).to_le_bytes());
            img[PE_OFF + 22..PE_OFF + 24].copy_from_slice(&chars.to_le_bytes());
            img[OPT_OFF..OPT_OFF + 2].copy_from_slice(&0x020bu16.to_le_bytes());
            img[OPT_OFF + 24..OPT_OFF + 32].copy_from_slice(&base.to_le_bytes());
            img[OPT_OFF + 32..OPT_OFF + 36].copy_from_slice(&0x1000u32.to_le_bytes());
            img[OPT_OFF + 36..OPT_OFF + 40].copy_from_slice(&0x200u32.to_le_bytes());
            img[OPT_OFF + 56..OPT_OFF + 60].copy_from_slice(&size.to_le_bytes());
            img[OPT_OFF + 60..OPT_OFF + 64].copy_from_slice(&(RAW_OFF as u32).to_le_bytes());
            img[OPT_OFF + 70..OPT_OFF + 72].copy_from_slice(&dll_chars.to_le_bytes());
            img[OPT_OFF + 108..OPT_OFF + 112].copy_from_slice(&16u32.to_le_bytes());
            img[SEC_OFF..SEC_OFF + 6].copy_from_slice(b".reloc");
            img[SEC_OFF + 8..SEC_OFF + 12].copy_from_slice(&0x200u32.to_le_bytes());
            img[SEC_OFF + 12..SEC_OFF + 16].copy_from_slice(&0x1000u32.to_le_bytes());
            img[SEC_OFF + 16..SEC_OFF + 20].copy_from_slice(&0x200u32.to_le_bytes());
            img[SEC_OFF + 20..SEC_OFF + 24].copy_from_slice(&(RAW_OFF as u32).to_le_bytes());
            if let Some(entry) = reloc_entry {
                let dir = OPT_OFF + 112 + 5 * 8;
                img[dir..dir + 4].copy_from_slice(&0x1000u32.to_le_bytes());
                img[dir + 4..dir + 8].copy_from_slice(&12u32.to_le_bytes());
                img[RAW_OFF..RAW_OFF + 4].copy_from_slice(&0x1000u32.to_le_bytes());
                img[RAW_OFF + 4..RAW_OFF + 8].copy_from_slice(&12u32.to_le_bytes());
                img[RAW_OFF + 8..RAW_OFF + 10].copy_from_slice(&entry.to_le_bytes());
            }
            img
        };
        let check = |bytes: Vec<u8>| {
            let pe = pe_image::Pe::parse(&bytes).unwrap();
            preferred_macos_exe_base_for_pe(&pe)
        };
        let big = 64 * 1024 * 1024;
        assert_eq!(check(make(0x1_4000_0000, big, 0x0022, 0x0040, Some(0xa010))), Some(HIGH_MACOS_EXE_BASE));
        assert_eq!(check(make(0x1_4000_0000, 16 * 1024 * 1024, 0x0022, 0x0040, Some(0xa010))), None);
        assert_eq!(check(make(0x81_4000_0000, big, 0x0022, 0x0040, Some(0xa010))), None);
        assert_eq!(check(make(0x1_4000_0000, big, 0x2022, 0x0040, Some(0xa010))), None); // DLL
        assert_eq!(check(make(0x1_4000_0000, big, 0x0023, 0x0040, Some(0xa010))), None); // relocs stripped
        assert_eq!(check(make(0x1_4000_0000, big, 0x0002, 0x0040, Some(0xa010))), None); // not LAA
        assert_eq!(check(make(0x1_4000_0000, big, 0x0022, 0x0000, Some(0xa010))), None); // no DYNAMIC_BASE
        assert_eq!(check(make(0x1_4000_0000, big, 0x0022, 0x0040, None)), None); // no relocs
        assert_eq!(check(make(0x1_4000_0000, big, 0x0022, 0x0040, Some(0x3010))), None); // HIGHLOW
    }
}
