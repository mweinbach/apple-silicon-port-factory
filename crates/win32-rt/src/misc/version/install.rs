//! VerInstallFile. Adapted from Wine 12.0-rc2 dlls/version/version.c,
//! Copyright 1996,1997 Marcus Meissner, 1997 David Cuthbert, 1999
//! Ulrich Weigand, 2005 Paul Vriens. LGPL-2.1-or-later.
//! Windows SDK verrsrc.h and Microsoft Learn VerInstallFileW.
//!
//! Expand into a new sibling, compare the expanded version and atomically
//! replace the destination only after all input has been checked. Never
//! accept an arbitrary caller-supplied file as the installation temporary.
use super::{query_ver_node, version_resource};
use crate::kernel32::{
    file::staging::{Slot, Stamp, Temporary},
    guest, string,
};
use crate::thread::defer_lock;
use crate::types::err;
use std::collections::BTreeMap;
use std::sync::Mutex;

const FORCE: u32 = 1;
const DONT_DELETE: u32 = 2;
const TEMP_FILE: u32 = 1;
const MISMATCH: u32 = 2;
const SRC_OLD: u32 = 4;
const DIFF_LANG: u32 = 8;
const DIFF_CODEPAGE: u32 = 16;
const DIFF_TYPE: u32 = 32;
const WRITE_PROT: u32 = 64;
const IN_USE: u32 = 128;
const NO_SPACE: u32 = 256;
const ACCESS: u32 = 512;
const SHARING: u32 = 1024;
const CREATE: u32 = 0x800;
const RENAME: u32 = 0x2000;
const DELETE_CURRENT: u32 = 0x4000;
const NO_MEMORY: u32 = 0x8000;
const SOURCE: u32 = 0x10000;
const DESTINATION: u32 = 0x20000;
const BUFFER: u32 = 0x40000;

fn error(code: u32, operation: u32) -> u32 {
    match code {
        err::ERROR_ACCESS_DENIED | err::ERROR_NOACCESS => operation | ACCESS,
        err::ERROR_SHARING_VIOLATION | 33 => operation | IN_USE | SHARING,
        err::ERROR_WRITE_PROTECT => WRITE_PROT,
        err::ERROR_NOT_ENOUGH_MEMORY => NO_MEMORY,
        112 => NO_SPACE,
        _ => operation,
    }
}

#[derive(Default)]
struct Version {
    number: (u32, u32),
    kind: [u32; 3],
    translations: Vec<[u16; 2]>,
}

fn parse(blob: &[u8]) -> Option<Version> {
    let (start, size, _) = query_ver_node(blob, r"\")?;
    if size < 52 {
        return None;
    }
    let data = blob.get(start..start + 52)?;
    let field = |offset: usize| u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
    if field(0) != 0xfeef04bd {
        return None;
    }
    let mut translations = vec![];
    if let Some((off, size, false)) = query_ver_node(blob, r"\VarFileInfo\Translation") {
        for bytes in blob.get(off..off + size)?.chunks_exact(4) {
            translations.push([
                u16::from_le_bytes([bytes[0], bytes[1]]),
                u16::from_le_bytes([bytes[2], bytes[3]]),
            ]);
        }
    }
    Some(Version {
        number: (field(8), field(12)),
        kind: [field(32), field(36), field(40)],
        translations,
    })
}

fn version(slot: &Slot) -> Result<Option<Version>, u32> {
    let languages = crate::ntdll::resource_language_order(0)
        .into_iter()
        .map(u32::from)
        .collect::<Vec<_>>();
    slot.inspect(|file, _| match version_resource(file, &languages) {
        Ok(blob) => Ok(parse(&blob)),
        Err(super::pe::ERROR_FILE_INVALID | 1812..=1815) => Ok(None),
        Err(e) => Err(e),
    })
}

fn compare(old: Option<&Version>, new: Option<&Version>) -> u32 {
    let Some(old) = old else { return 0 };
    let Some(new) = new else {
        return SRC_OLD | MISMATCH;
    };
    let mut flags = 0;
    if new.number < old.number {
        flags |= SRC_OLD;
    }
    if new.kind != old.kind {
        flags |= DIFF_TYPE;
    }
    if !old.translations.is_empty()
        && !new.translations.is_empty()
        && !new
            .translations
            .iter()
            .any(|item| old.translations.contains(item))
    {
        flags |= DIFF_LANG;
    }
    if !new.translations.is_empty()
        && new.translations.iter().all(|&[_, cp]| {
            !matches!(cp, 0 | 1200 | 1201) && unsafe { string::IsValidCodePage(cp.into()) == 0 }
        })
    {
        flags |= DIFF_CODEPAGE;
    }
    if flags == 0 {
        0
    } else {
        flags | MISMATCH
    }
}

unsafe fn input(p: *const u8, wide: bool, limit: usize) -> Result<String, u32> {
    String::from_utf16(&guest::text(p, wide, limit)?).map_err(|_| err::ERROR_INVALID_NAME)
}

fn filename(value: &str) -> bool {
    !value.is_empty()
        && !matches!(value, "." | "..")
        && !value.contains(['\\', '/', ':', '%', '?', '*'])
        && !value.ends_with(['.', ' '])
}

fn join(dir: &str, name: &str) -> String {
    format!(r"{}\{name}", dir.trim_end_matches(['\\', '/']))
}

// Keep only the identities of returned temporary names, never an open
// handle. A changed inode or change time invalidates a force-install retry.
static PENDING: Mutex<BTreeMap<String, (String, Stamp)>> = Mutex::new(BTreeMap::new());

struct Output {
    text: *mut u8,
    count: *mut u32,
    wide: bool,
    capacity: u32,
}

impl Output {
    unsafe fn retain(&self, temp: Temporary, dest: &str, dir: &str) -> Result<u32, u32> {
        let name = temp.filename().to_owned();
        let needed = name.len() as u32 + 1;
        guest::write(self.count, &needed.to_le_bytes()).map_err(|_| BUFFER)?;
        if self.text.is_null() || self.capacity < needed {
            return Ok(BUFFER);
        }
        let bytes: Vec<u8> = if self.wide {
            name.encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect()
        } else {
            name.bytes().chain([0]).collect()
        };
        if !guest::writable(self.text, bytes.len()) {
            return Ok(BUFFER);
        }
        let key = join(dir, &name).to_ascii_uppercase();
        let mut pending = defer_lock(&PENDING);
        if pending.len() >= 256 && !pending.contains_key(&key) {
            return Err(NO_MEMORY);
        }
        let id = temp.keep().map_err(|e| error(e, CREATE))?;
        pending.insert(key, (dest.to_ascii_uppercase(), id));
        guest::write(self.text, &bytes).map_err(|_| BUFFER)?;
        Ok(TEMP_FILE)
    }

    unsafe fn reuse(&self, dest: &str, dir: &str) -> Result<Option<Temporary>, u32> {
        if self.text.is_null() || self.capacity == 0 {
            return Ok(None);
        }
        let name =
            input(self.text, self.wide, (self.capacity as usize).min(32768)).map_err(|_| BUFFER)?;
        if name.is_empty() {
            return Ok(None);
        }
        let name = name.strip_prefix('\\').unwrap_or(&name);
        if !filename(name) {
            return Err(ACCESS | SOURCE);
        }
        let file = join(dir, name);
        let key = file.to_ascii_uppercase();
        let mut pending = defer_lock(&PENDING);
        let Some((target, id)) = pending.get(&key) else {
            return Err(ACCESS | SOURCE);
        };
        if !target.eq_ignore_ascii_case(dest) {
            return Err(ACCESS | SOURCE);
        }
        let temp = Temporary::reuse(&file, *id).map_err(|e| error(e, SOURCE))?;
        pending.remove(&key);
        Ok(Some(temp))
    }
}

unsafe fn install(
    flags: u32,
    src: *const u8,
    dst: *const u8,
    from: *const u8,
    to: *const u8,
    current: *const u8,
    out: Output,
) -> Result<u32, u32> {
    if flags & !(FORCE | DONT_DELETE) != 0 {
        return Err(SOURCE);
    }
    let source = input(src, out.wide, 32768).map_err(|_| SOURCE)?;
    let file = input(dst, out.wide, 32768).map_err(|_| DESTINATION)?;
    if !filename(&source) {
        return Err(SOURCE);
    }
    if !filename(&file) {
        return Err(DESTINATION);
    }
    let from = input(from, out.wide, 32768).map_err(|_| SOURCE)?;
    if from.is_empty() {
        return Err(SOURCE);
    }
    if !guest::writable(out.count, 4) {
        return Err(BUFFER);
    }
    let to = if to.is_null() {
        String::new()
    } else {
        input(to, out.wide, 32768).map_err(|_| DESTINATION)?
    };
    let dir = if to.is_empty() { &from } else { &to };
    let old = if current.is_null() || flags & DONT_DELETE != 0 {
        String::new()
    } else {
        input(current, out.wide, 32768).map_err(|_| DELETE_CURRENT)?
    };
    let dest = join(dir, &file);
    let target = Slot::destination(&dest).map_err(|e| error(e, DESTINATION))?;

    let mut temporary = None;
    if flags & FORCE != 0 {
        temporary = out.reuse(&dest, dir)?;
    }
    let temp = match temporary {
        Some(temp) => temp,
        None => {
            let src = Slot::source(&join(&from, &source)).map_err(|e| error(e, SOURCE))?;
            if src.stamp() == target.stamp() {
                return Err(ACCESS | SOURCE);
            }
            let temp = target.temporary("ver").map_err(|e| error(e, CREATE))?;
            temp.expand(&src).map_err(|e| error(e, SOURCE))?;
            temp
        }
    };
    if flags & FORCE == 0 && target.exists() {
        let previous = version(&target).map_err(|e| error(e, DESTINATION))?;
        if previous.is_some() {
            let incoming = version(&temp.slot).map_err(|e| error(e, SOURCE))?;
            let mismatch = compare(previous.as_ref(), incoming.as_ref());
            if mismatch != 0 {
                return Ok(mismatch | out.retain(temp, &dest, dir).unwrap_or_else(|e| e));
            }
        }
    }
    let remove = if !old.is_empty() && !old.eq_ignore_ascii_case(dir) {
        Some(Slot::destination(&join(&old, &file)))
    } else {
        None
    };
    // Keep the original intact on any preflight or copy error.
    target.install(temp).map_err(|e| error(e, RENAME))?;
    if let Some(current) = remove {
        let current = current.map_err(|e| error(e, DELETE_CURRENT))?;
        if current.exists() && current.stamp() != target.stamp() {
            current.remove().map_err(|e| error(e, DELETE_CURRENT))?;
        }
    }
    Ok(0)
}

unsafe fn dispatch(
    flags: u32,
    src: *const u8,
    dst: *const u8,
    from: *const u8,
    to: *const u8,
    current: *const u8,
    text: *mut u8,
    count: *mut u32,
    wide: bool,
) -> u32 {
    let capacity = guest::read::<4>(count.cast())
        .map(u32::from_le_bytes)
        .unwrap_or(0);
    install(
        flags,
        src,
        dst,
        from,
        to,
        current,
        Output {
            text,
            count,
            wide,
            capacity,
        },
    )
    .unwrap_or_else(|e| e)
}

pub unsafe extern "win64" fn VerInstallFileA(
    flags: u32,
    src: *const u8,
    dst: *const u8,
    from: *const u8,
    to: *const u8,
    current: *const u8,
    text: *mut u8,
    count: *mut u32,
) -> u32 {
    dispatch(flags, src, dst, from, to, current, text, count, false)
}
pub unsafe extern "win64" fn VerInstallFileW(
    flags: u32,
    src: *const u16,
    dst: *const u16,
    from: *const u16,
    to: *const u16,
    current: *const u16,
    text: *mut u16,
    count: *mut u32,
) -> u32 {
    dispatch(
        flags,
        src.cast(),
        dst.cast(),
        from.cast(),
        to.cast(),
        current.cast(),
        text.cast(),
        count,
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::{null, null_mut};

    #[test]
    fn version_mismatches_are_composable_and_source_absence_is_not_success() {
        let mut current = Version {
            number: (3, 1),
            kind: [4, 2, 0],
            translations: vec![[0x409, 1200]],
        };
        let next = Version {
            number: (3, 0),
            kind: [4, 1, 0],
            translations: vec![[0x409, 1252]],
        };
        assert_eq!(
            compare(Some(&current), Some(&next)),
            MISMATCH | SRC_OLD | DIFF_TYPE | DIFF_LANG
        );
        current.translations.push([0x409, 1252]);
        assert_eq!(
            compare(Some(&current), Some(&next)),
            MISMATCH | SRC_OLD | DIFF_TYPE
        );
        assert_eq!(compare(Some(&next), Some(&next)), 0);
        assert_eq!(compare(Some(&next), None), MISMATCH | SRC_OLD);
        unsafe {
            assert_eq!(
                VerInstallFileA(
                    0,
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    null_mut(),
                    null_mut()
                ),
                SOURCE
            );
        }
    }

    struct Root(std::path::PathBuf);
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn expanded_install_uses_a_staged_sibling_and_refuses_unowned_force_paths() {
        let root = std::env::temp_dir().join(format!(
            "version-stage-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let root = Root(root);
        let _guard = crate::path::tests::scoped_mount_for_test(r"Q:\version-stage", &root.0);
        let dir = to_wide_z(r"Q:\version-stage");
        let source = to_wide_z("source.tx_");
        let dest = to_wide_z("out.txt");
        std::fs::write(
            root.0.join("source.tx_"),
            b"SZDD\x88\xf0\x27\x33At\x03\0\0\0\x07abc",
        )
        .unwrap();
        std::fs::write(root.0.join("out.txt"), b"old").unwrap();
        let mut tmp = [0u16; 40];
        let mut size = 40;
        unsafe {
            let flags = VerInstallFileW(
                0,
                source.as_ptr(),
                dest.as_ptr(),
                dir.as_ptr(),
                null(),
                null(),
                tmp.as_mut_ptr(),
                &mut size,
            );
            assert_eq!(flags, 0);
            assert_eq!(std::fs::read(root.0.join("out.txt")).unwrap(), b"abc");
            tmp[..4].copy_from_slice(&[46, 46, 92, 0]);
            assert_eq!(
                VerInstallFileW(
                    FORCE,
                    source.as_ptr(),
                    dest.as_ptr(),
                    dir.as_ptr(),
                    null(),
                    null(),
                    tmp.as_mut_ptr(),
                    &mut size
                ),
                ACCESS | SOURCE
            );
            assert_eq!(std::fs::read(root.0.join("out.txt")).unwrap(), b"abc");
            assert_eq!(std::fs::read_dir(&root.0).unwrap().count(), 2);
        }
    }
}
