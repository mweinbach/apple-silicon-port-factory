//! Direct single-file installs. Adapted from Wine 12.0-rc2
//! dlls/setupapi/queue.c, copyright 2002 Alexandre Julliard for CodeWeavers.
//! Source-disk, destination-name and copy-style rules follow SetupInstallFileExW.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::{
    cfgmgr, compression, file_sections,
    inf::{
        media,
        store::{component, mapped},
    },
};
use super::*;
use crate::kernel32::file::{CreateDirectoryW, DeleteFileW, RemoveDirectoryW};
use crate::misc::version::{load_version_blob, query_ver_node};
use crate::strings::to_wide_z;
use crate::teb::last_error;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::ptr::null_mut;

const DELETE_SOURCE: u32 = 1;
const REPLACE_ONLY: u32 = 2;
const NEWER: u32 = 4;
const NO_OVERWRITE: u32 = 8;
const LANGUAGE_AWARE: u32 = 0x20;
const SOURCE_PATH_ABSOLUTE: u32 = 0x80;
const FORCE_IN_USE: u32 = 0x200;
const FORCE_NO_OVERWRITE: u32 = 0x1000;
const FORCE_NEWER: u32 = 0x2000;
const NEWER_ONLY: u32 = 0x10000;
const COMPARE: u32 = NEWER | NEWER_ONLY | FORCE_NEWER | LANGUAGE_AWARE;
const LANG_MISMATCH: u32 = 0x10000;
const TARGET_EXISTS: u32 = 0x20000;
const TARGET_NEWER: u32 = 0x40000;

type Outcome<T> = Result<T, u32>;
fn identity(file: &Metadata) -> (u64, u64, i64, i64, u64) {
    (
        file.dev(),
        file.ino(),
        file.mtime(),
        file.mtime_nsec(),
        file.len(),
    )
}
fn metadata(path: &str) -> Outcome<Metadata> {
    let info = mapped(path)?
        .symlink_metadata()
        .map_err(|_| err::ERROR_FILE_NOT_FOUND)?;
    if !info.is_file() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(info)
}
fn destination_info(path: &str) -> Outcome<Option<Metadata>> {
    match metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND) => Ok(None),
        Err(e) => Err(e),
    }
}

#[derive(Default)]
struct Directories(Vec<String>);
impl Directories {
    fn create(&mut self, dest: &str) -> Outcome<()> {
        let mut dir = dest.rsplit_once('\\').ok_or(ERROR_INVALID_PARAMETER)?.0;
        let mut missing = Vec::new();
        while dir.len() > 2 {
            match mapped(dir) {
                Ok(host) if host.is_dir() => break,
                Err(err::ERROR_FILE_NOT_FOUND) => missing.push(dir),
                _ => return Err(err::ERROR_PATH_NOT_FOUND),
            }
            dir = dir.rsplit_once('\\').ok_or(err::ERROR_PATH_NOT_FOUND)?.0;
        }
        for dir in missing.into_iter().rev() {
            if unsafe { CreateDirectoryW(to_wide_z(dir).as_ptr(), null_mut()) } == FALSE {
                return Err(last_error());
            }
            self.0.push(dir.to_owned());
        }
        Ok(())
    }
}
impl Drop for Directories {
    fn drop(&mut self) {
        for dir in self.0.iter().rev() {
            if mapped(dir).is_ok() {
                unsafe {
                    RemoveDirectoryW(to_wide_z(dir).as_ptr());
                }
            }
        }
    }
}

fn version(file: &str) -> Option<(u64, Option<u16>)> {
    let bytes = load_version_blob(file)?;
    let (pos, len, _) = query_ver_node(&bytes, r"\")?;
    if len < 16 || bytes.get(pos..pos + 4)? != 0xfeef04bdu32.to_le_bytes() {
        return None;
    }
    let ms = u32::from_le_bytes(bytes.get(pos + 8..pos + 12)?.try_into().ok()?);
    let ls = u32::from_le_bytes(bytes.get(pos + 12..pos + 16)?.try_into().ok()?);
    let lang = query_ver_node(&bytes, r"\VarFileInfo\Translation").and_then(|(offset, n, _)| {
        if n < 4 {
            return None;
        }
        Some(u16::from_le_bytes(
            bytes.get(offset..offset + 2)?.try_into().ok()?,
        ))
    });
    Some(((u64::from(ms) << 32) | u64::from(ls), lang))
}

struct Handler {
    address: usize,
    context: LPVOID,
}

impl Handler {
    unsafe fn permit<T: Unit>(
        &self,
        message: u32,
        source: &str,
        target: &str,
        languages: u32,
    ) -> Outcome<bool> {
        if self.address == 0 {
            return Ok(false);
        }
        let source = callback_string::<T>(source);
        let target = callback_string::<T>(target);
        let paths = FilePaths {
            source: source.as_ptr(),
            target: target.as_ptr(),
            error: 0,
            flags: 0,
        };
        if !crate::kernel32::threadpool::valid_callback(self.address) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        Ok(crate::call_guest8(
            self.address,
            self.context as u64,
            message as u64,
            std::ptr::addr_of!(paths) as u64,
            languages as u64,
            0,
            0,
            0,
            0,
        ) as u32
            != 0)
    }

    unsafe fn compare<T: Unit>(
        &self,
        source: &str,
        expanded: &str,
        target: &str,
        style: u32,
        src: &Metadata,
        dst: &Metadata,
    ) -> Outcome<bool> {
        let mut notify = 0;
        let mut languages = 0;
        let newer = style & (NEWER | NEWER_ONLY | FORCE_NEWER) != 0;
        let check_strict = style & (NEWER_ONLY | FORCE_NEWER) != 0;
        match (version(expanded), version(target)) {
            (Some((a, lang_a)), Some((b, lang_b))) => {
                if newer && (a < b || (check_strict && a == b)) {
                    notify |= TARGET_NEWER
                }
                if let (Some(from), Some(to)) = (lang_a, lang_b) {
                    if style & LANGUAGE_AWARE != 0 && from != to {
                        notify |= LANG_MISMATCH;
                        languages = u32::from(from) | (u32::from(to) << 16);
                    }
                }
            }
            _ if style & FORCE_NEWER != 0 => {
                let a = src.modified().map_err(|_| err::ERROR_INVALID_DATA)?;
                let b = dst.modified().map_err(|_| err::ERROR_INVALID_DATA)?;
                if a <= b {
                    return Ok(false);
                }
            }
            _ => {}
        }
        if notify == 0 {
            return Ok(true);
        }
        if style & FORCE_NEWER != 0 && notify & TARGET_NEWER != 0 {
            return Ok(false);
        }
        self.permit::<T>(notify, source, target, languages)
    }
}

// Ok(false) is a documented no-copy decision. SetupInstallFile returns FALSE
// and sets NO_ERROR, while an INF section may continue with its next entry.
pub(super) unsafe fn perform<T: Unit>(
    entry: &CopyOp,
    callback: usize,
    context: LPVOID,
    in_use: &mut bool,
) -> Outcome<bool> {
    let handler = Handler {
        address: callback,
        context,
    };
    let style = entry.style;
    if style & !0x11_f7ff != 0 || entry._security.is_some() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let (source, src) = compression::locate(&entry.source, true, |path| {
        metadata(&path).map(|m| (path, m))
    })?;
    let raw = style & SP_COPY_NODECOMP != 0;
    let mut target = crate::path::absolute(&entry.target);
    if raw {
        // The actual located name may use a compressed extension.
        target = copy_target("", &source, Some(&target), style)?;
    }
    let prior = destination_info(&target)?;
    if let Some(dst) = &prior {
        if (src.dev(), src.ino()) == (dst.dev(), dst.ino()) {
            return Err(err::ERROR_SHARING_VIOLATION);
        }
        if style & FORCE_NO_OVERWRITE != 0 {
            return Ok(false);
        }
        if style & NO_OVERWRITE != 0 && !handler.permit::<T>(TARGET_EXISTS, &source, &target, 0)? {
            return Ok(false);
        }
        if style & FORCE_IN_USE != 0 {
            *in_use = true;
            // The standard guest has no privilege to schedule reboot-time replacements.
            return Err(err::ERROR_ACCESS_DENIED);
        }
    } else if style & REPLACE_ONLY != 0 {
        return Ok(false);
    }
    let mut directories = Directories::default();
    directories.create(&target)?;
    let pending = compression::stage_copy(&source, &target, raw.then_some(0), prior.is_some())?;
    if let Some(dst) = &prior {
        if !raw
            && style & COMPARE != 0
            && !handler.compare::<T>(&source, &pending.file, &target, style, &src, dst)?
        {
            return Ok(false);
        }
    }
    // A guest notification can perform an arbitrary file operation. Never
    // replace an object or delete a source different from the one checked.
    if prior.as_ref().map(identity) != destination_info(&target)?.as_ref().map(identity)
        || identity(&src) != identity(&metadata(&source)?)
    {
        return Err(err::ERROR_SHARING_VIOLATION);
    }
    let status = pending.publish(prior.is_some());
    if status == Err(err::ERROR_SHARING_VIOLATION) {
        *in_use = true
    }
    status?;
    directories.0.clear();
    if style & DELETE_SOURCE != 0
        && metadata(&source)
            .as_ref()
            .is_ok_and(|m| identity(m) == identity(&src))
    {
        // Per SetupInstallFileEx, deletion failure does not undo a completed copy.
        DeleteFileW(to_wide_z(&source).as_ptr());
    }
    Ok(true)
}

unsafe fn define<T: Unit>(
    inf: HANDLE,
    line: *const u8,
    source: *const T,
    root: *const T,
    dest: *const T,
    style: u32,
) -> Outcome<CopyOp> {
    let root = if style & SP_COPY_SOURCE_ABSOLUTE != 0 || root.is_null() {
        String::new()
    } else {
        T::input(root).ok_or(ERROR_INVALID_PARAMETER)?
    };
    let ignored = style & (SP_COPY_SOURCE_ABSOLUTE | SOURCE_PATH_ABSOLUTE) != 0;
    let (source, directory, target, layout) = if !line.is_null() {
        let (owner, section, source, mut name) = media::copy_context(line)?;
        if !dest.is_null() {
            name = required(dest)?;
        }
        if !component(&name) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let directory = file_sections::destination(owner, Some(&section))?;
        (
            source,
            directory.to_string(),
            name,
            if inf.is_null() { owner } else { inf },
        )
    } else {
        let file = required(source)?;
        let dest = required(dest)?;
        let full = crate::path::absolute(&dest);
        let (parent, name) = full.rsplit_once('\\').ok_or(ERROR_INVALID_PARAMETER)?;
        if !component(name) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        (
            file,
            parent.to_owned(),
            name.to_owned(),
            if ignored { NULL } else { inf },
        )
    };
    if !layout.is_null() {
        let root = if root.is_empty() && style & SP_COPY_SOURCE_ABSOLUTE == 0 {
            sections::inf_directory(layout)?
        } else {
            root
        };
        let mut op =
            sections::from_layout(layout, None, &root, &source, &directory, &target, style)?;
        // Direct installs with INFCONTEXT receive an already selected disk
        // path. A SourceDisksFiles subdirectory still applies on that disk.
        if !line.is_null() && style & SP_COPY_SOURCE_ABSOLUTE == 0 {
            let media = media::media(layout, &source, None)?;
            op.source = source_path(&root, &media.directory, &source, style);
        }
        Ok(op)
    } else {
        Ok(CopyOp {
            source: source_path(&root, "", &source, style),
            target: copy_target(&directory, &source, Some(&target), style)?,
            description: None,
            tagfile: None,
            _security: None,
            style,
        })
    }
}

unsafe fn install<T: Unit>(
    inf: HANDLE,
    line: *const u8,
    source: *const T,
    root: *const T,
    dest: *const T,
    style: u32,
    handler: usize,
    context: LPVOID,
    in_use: *mut BOOL,
) -> Outcome<()> {
    if !cfgmgr::accessible(in_use as usize, 4, true) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let op = define(inf, line, source, root, dest, style)?;
    let mut busy = false;
    let status = perform::<T>(&op, handler, context, &mut busy);
    if status.is_ok() || busy {
        in_use.write_unaligned(busy as BOOL)
    }
    if status? {
        Ok(())
    } else {
        Err(0)
    }
}
macro_rules! direct {
    ($base:ident,$extended:ident,$text:ty) => {
        pub unsafe extern "win64" fn $base(
            inf: HANDLE,
            line: *const u8,
            source: $text,
            root: $text,
            dest: $text,
            style: u32,
            handler: usize,
            context: LPVOID,
        ) -> BOOL {
            let mut used = FALSE;
            result(install(
                inf, line, source, root, dest, style, handler, context, &mut used,
            ))
        }
        pub unsafe extern "win64" fn $extended(
            inf: HANDLE,
            line: *const u8,
            source: $text,
            root: $text,
            dest: $text,
            style: u32,
            handler: usize,
            context: LPVOID,
            used: *mut BOOL,
        ) -> BOOL {
            result(install(
                inf, line, source, root, dest, style, handler, context, used,
            ))
        }
    };
}
direct!(SetupInstallFileA, SetupInstallFileExA, LPCSTR);
direct!(SetupInstallFileW, SetupInstallFileExW, LPCWSTR);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::setupapi::{
        SetupCloseInfFile, SetupFindFirstLineW, SetupOpenInfFileW, SetupSetDirectoryIdW,
    };
    use file_sections::tests::TestMount;
    use std::ptr::null;

    #[test]
    fn absolute_copy_style_preserves_unneeded_targets_and_sets_only_bound_output() {
        let mut mount = TestMount::new();
        let from = mount.write("source", b"changed");
        let dest = mount.write("target", b"original");
        let read = || std::fs::read(mapped(&dest).unwrap()).unwrap();
        unsafe {
            let mut raw = [0xabu8; 6];
            let used = raw.as_mut_ptr().add(1).cast();
            let copy = |style| {
                SetupInstallFileExW(
                    NULL,
                    null(),
                    to_wide_z(&from).as_ptr(),
                    null(),
                    to_wide_z(&dest).as_ptr(),
                    SP_COPY_SOURCE_ABSOLUTE | style,
                    0,
                    NULL,
                    used,
                )
            };
            assert_eq!(copy(0x80000000), FALSE);
            assert_eq!(raw, [0xab; 6]);
            assert_eq!(copy(NO_OVERWRITE), FALSE);
            assert_eq!(last_error(), 0);
            assert_eq!(raw, [0xab, 0, 0, 0, 0, 0xab]);
            assert_eq!(copy(FORCE_IN_USE), FALSE);
            assert_eq!(last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(raw, [0xab, 1, 0, 0, 0, 0xab]);
            assert_eq!(read(), b"original");
            assert_eq!(copy(REPLACE_ONLY | DELETE_SOURCE), TRUE);
            assert_eq!(read(), b"changed");
            assert!(!crate::path::to_host(&from).unwrap().exists());
        }
    }

    #[test]
    fn direct_inf_copy_uses_context_and_mapped_destination() {
        let mut mount = TestMount::new();
        let root = to_wide_z(&mount.root);
        let _src = mount.write("source.dat", b"content");
        let target = mount.write("leaf.txt", b"");
        let ini=b"[Version]\nSignature=\"$Windows NT$\"\n[DestinationDirs]\nCopy=32769\n[Copy]\nleaf.txt,source.dat\n";
        let name = to_wide_z(&mount.write("copy.inf", ini));
        unsafe {
            let inf = SetupOpenInfFileW(name.as_ptr(), null(), 2, null_mut());
            assert_ne!(inf, INVALID_HANDLE_VALUE);
            assert_eq!(SetupSetDirectoryIdW(inf, 32769, root.as_ptr()), TRUE);
            let mut bytes = [0u8; 25];
            let p = bytes.as_mut_ptr().add(1);
            assert_eq!(
                SetupFindFirstLineW(inf, to_wide_z("Copy").as_ptr(), null(), p),
                TRUE
            );
            assert_eq!(
                SetupInstallFileW(inf, p, null(), root.as_ptr(), null(), 0, 0, NULL),
                TRUE
            );
            assert_eq!(std::fs::read(mapped(&target).unwrap()).unwrap(), b"content");
            SetupCloseInfFile(inf);
            assert_eq!(
                SetupInstallFileW(inf, p, null(), root.as_ptr(), null(), 0, 0, NULL),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
        }
    }
}
