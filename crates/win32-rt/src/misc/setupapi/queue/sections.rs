//! Queue-only SetupAPI INF operations. Adapted from Wine 12.0-rc2
//! dlls/setupapi/queue.c and install.c, copyright 2002 Alexandre Julliard
//! for CodeWeavers, and include/setupapi.h.
//! Header copyright 2000 James Hatheway and 2007 Juan Lang.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::super::file_sections::{self, text, Action, File, Kind};
use super::super::inf::{SetupGetInfInformationW, SetupQueryInfFileInformationW};
use super::*;
use crate::teb::last_error;
use std::ptr::{null, null_mut};

const SP_COPY_SOURCEPATH_ABSOLUTE: u32 = 0x80;

pub(super) fn inf_full_path(inf: HANDLE) -> Result<String, u32> {
    let mut needed = 0;
    unsafe {
        if SetupGetInfInformationW(inf, 1, null_mut(), 0, &mut needed) == FALSE {
            return Err(last_error());
        }
        let mut info = vec![0u8; needed as usize];
        if SetupGetInfInformationW(inf, 1, info.as_mut_ptr(), needed, null_mut()) == FALSE {
            return Err(last_error());
        }
        text(|out, cap, len| SetupQueryInfFileInformationW(info.as_ptr(), 0, out, cap, len))
    }
}

pub(super) fn inf_directory(inf: HANDLE) -> Result<String, u32> {
    let name = inf_full_path(inf)?;
    name.rsplit_once(['\\', '/'])
        .map(|(dir, _)| dir.to_owned())
        .ok_or(err::ERROR_INVALID_DATA)
}

pub(super) fn from_layout(
    inf: HANDLE,
    arch: Option<&str>,
    root: &str,
    file: &str,
    directory: &str,
    target: &str,
    style: u32,
) -> Result<CopyOp, u32> {
    let mut source_dir = root.to_owned();
    let media = if style & SP_COPY_SOURCE_ABSOLUTE == 0 {
        super::super::inf::media::media(inf, file, arch)?
    } else {
        Default::default()
    };
    if style & SP_COPY_SOURCEPATH_ABSOLUTE == 0 {
        if let Some(ref path) = media.path {
            source_dir = combine(root, path);
        }
    }
    Ok(CopyOp {
        source: source_path(&source_dir, &media.directory, file, style),
        target: copy_target(directory, file, Some(target), style)?,
        style,
        description: media.description,
        tagfile: media.tag,
        _security: None,
    })
}

// CopyFiles line flags (COPYFLG_*) do not share their bit positions with
// SetupQueueCopy's SP_COPY_* flags. Translate the corresponding definitions.
pub(super) fn copy_style(mut style: u32, flags: u32) -> u32 {
    if flags & 0x0004 != 0 {
        style &= !(0x0004 | 0x2000 | 0x1_0000); // NOVERSIONCHECK
    }
    for (line, copy) in [
        (0x0001, 0x4000),    // WARN_IF_SKIP
        (0x0002, 0x0400),    // NOSKIP
        (0x0008, 0x0200),    // FORCE_FILE_IN_USE
        (0x0010, 0x0008),    // NO_OVERWRITE
        (0x0040, 0x1_0000),  // OVERWRITE_OLDER_ONLY
        (0x0400, 0x0002),    // REPLACEONLY
        (0x0800, 0x0010),    // NODECOMP
        (0x1000, 0x8_0000),  // REPLACE_BOOT_FILE
        (0x2000, 0x10_0000), // NOPRUNE
    ] {
        if flags & line != 0 {
            style |= copy;
        }
    }
    style
}

fn enqueue_files(
    queue: HANDLE,
    layout: HANDLE,
    root: &str,
    files: Vec<File>,
    style: u32,
) -> Result<(), u32> {
    let arch = with_queue(queue, |q| q.architecture)?;
    let mut pending = Queue::default();
    let mut bytes = 0;
    for File {
        directory,
        target,
        action,
    } in files
    {
        match action {
            Action::Copy { source, flags } => {
                let copy = from_layout(
                    layout,
                    arch,
                    root,
                    &source,
                    &directory,
                    &target,
                    copy_style(style, flags),
                )?;
                file_sections::account_bytes(
                    &mut bytes,
                    copy.source.len()
                        + copy.target.len()
                        + copy.description.as_ref().map_or(0, String::len)
                        + copy.tagfile.as_ref().map_or(0, String::len),
                )?;
                pending.copies.push(Arc::new(copy));
            }
            Action::Delete => {
                let target = combine(&directory, &target);
                file_sections::account_bytes(&mut bytes, target.len())?;
                pending.deletes.push(Arc::new(target));
            }
            Action::Rename { source } => {
                let source = combine(&directory, &source);
                let target = combine(&directory, &target);
                file_sections::account_bytes(&mut bytes, source.len() + target.len())?;
                pending.renames.push(Arc::new((source, target)));
            }
        }
    }
    let backup_inf = inf_full_path(layout).ok();
    update_queue(queue, |q| {
        // Reserve all three subqueues before publishing any entry.
        q.copies
            .try_reserve(pending.copies.len())
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        q.renames
            .try_reserve(pending.renames.len())
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        q.deletes
            .try_reserve(pending.deletes.len())
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        q.copies.append(&mut pending.copies);
        q.renames.append(&mut pending.renames);
        q.deletes.append(&mut pending.deletes);
        if q.backup_inf.is_none() {
            q.backup_inf = backup_inf;
        }
        Ok(())
    })?
}

unsafe fn default_copy<T: Unit>(
    queue: HANDLE,
    inf: HANDLE,
    root: *const T,
    source: *const T,
    target: *const T,
    style: u32,
) -> Result<(), u32> {
    check_building(queue)?;
    let root = T::input(root).ok_or(ERROR_INVALID_PARAMETER)?;
    let file = required(source)?;
    let target = required(target)?;
    let dir = file_sections::destination(inf, None)?;
    let arch = with_queue(queue, |q| q.architecture)?;
    let copy = from_layout(inf, arch, &root, &file, &dir, &target, style)?;
    let backup_inf = inf_full_path(inf).ok();
    update_queue(queue, |q| {
        q.copies.push(Arc::new(copy));
        if q.backup_inf.is_none() {
            q.backup_inf = backup_inf;
        }
    })
}

pub unsafe extern "win64" fn SetupQueueDefaultCopyA(
    queue: HANDLE,
    inf: HANDLE,
    root: LPCSTR,
    source: LPCSTR,
    target: LPCSTR,
    style: u32,
) -> BOOL {
    result(default_copy(queue, inf, root, source, target, style))
}

pub unsafe extern "win64" fn SetupQueueDefaultCopyW(
    queue: HANDLE,
    inf: HANDLE,
    root: LPCWSTR,
    source: LPCWSTR,
    target: LPCWSTR,
    style: u32,
) -> BOOL {
    result(default_copy(queue, inf, root, source, target, style))
}

unsafe fn section<T: Unit>(
    queue: HANDLE,
    root: *const T,
    inf: HANDLE,
    list: HANDLE,
    name: *const T,
    style: u32,
    kind: Kind,
) -> Result<(), u32> {
    check_building(queue)?;
    let root = if kind == Kind::Copy {
        T::input(root).ok_or(ERROR_INVALID_PARAMETER)?
    } else {
        String::new()
    };
    let name = required(name)?;
    let files = file_sections::section(inf, list, &name, kind)?;
    let layout = if inf.is_null() { list } else { inf };
    enqueue_files(queue, layout, &root, files, style)
}

pub unsafe extern "win64" fn SetupQueueCopySectionA(
    queue: HANDLE,
    root: LPCSTR,
    inf: HANDLE,
    list: HANDLE,
    name: LPCSTR,
    style: u32,
) -> BOOL {
    result(section(queue, root, inf, list, name, style, Kind::Copy))
}

pub unsafe extern "win64" fn SetupQueueCopySectionW(
    queue: HANDLE,
    root: LPCWSTR,
    inf: HANDLE,
    list: HANDLE,
    name: LPCWSTR,
    style: u32,
) -> BOOL {
    result(section(queue, root, inf, list, name, style, Kind::Copy))
}

pub unsafe extern "win64" fn SetupQueueDeleteSectionA(
    queue: HANDLE,
    inf: HANDLE,
    list: HANDLE,
    name: LPCSTR,
) -> BOOL {
    result(section(queue, null(), inf, list, name, 0, Kind::Delete))
}

pub unsafe extern "win64" fn SetupQueueDeleteSectionW(
    queue: HANDLE,
    inf: HANDLE,
    list: HANDLE,
    name: LPCWSTR,
) -> BOOL {
    result(section(queue, null(), inf, list, name, 0, Kind::Delete))
}

pub unsafe extern "win64" fn SetupQueueRenameSectionA(
    queue: HANDLE,
    inf: HANDLE,
    list: HANDLE,
    name: LPCSTR,
) -> BOOL {
    result(section(queue, null(), inf, list, name, 0, Kind::Rename))
}

pub unsafe extern "win64" fn SetupQueueRenameSectionW(
    queue: HANDLE,
    inf: HANDLE,
    list: HANDLE,
    name: LPCWSTR,
) -> BOOL {
    result(section(queue, null(), inf, list, name, 0, Kind::Rename))
}

// A driver can contribute several DDInstall and interface sections.
// Resolve every entry before changing any caller-owned subqueue.
pub(in super::super) fn append_driver_files(
    queue: HANDLE,
    inf: HANDLE,
    sections: &[String],
    style: u32,
) -> Result<(), u32> {
    check_building(queue)?;
    let root = inf_directory(inf)?;
    let mut files = Vec::new();
    let mut total = 0usize;
    for name in sections {
        let additions = file_sections::install(inf, name, true)?;
        for row in &additions {
            let extra = match &row.action {
                Action::Copy { source, .. } | Action::Rename { source } => source.len(),
                Action::Delete => 0,
            };
            file_sections::account_bytes(
                &mut total,
                std::mem::size_of::<File>() + row.directory.len() + row.target.len() + extra,
            )?;
        }
        files.extend(additions);
    }
    enqueue_files(queue, inf, &root, files, style)
}

unsafe fn install_files<T: Unit>(
    inf: HANDLE,
    layout: HANDLE,
    queue: HANDLE,
    section: *const T,
    root: *const T,
    flags: u32,
) -> Result<(), u32> {
    check_building(queue)?;
    let files = file_sections::install(inf, &required(section)?, true)?;
    let root = match T::input(root) {
        Some(value) => value,
        None => inf_directory(inf)?,
    };
    let layout = if layout.is_null() { inf } else { layout };
    enqueue_files(queue, layout, &root, files, flags)
}

pub unsafe extern "win64" fn SetupInstallFilesFromInfSectionA(
    inf: HANDLE,
    layout: HANDLE,
    queue: HANDLE,
    section: LPCSTR,
    root: LPCSTR,
    flags: u32,
) -> BOOL {
    result(install_files(inf, layout, queue, section, root, flags))
}

pub unsafe extern "win64" fn SetupInstallFilesFromInfSectionW(
    inf: HANDLE,
    layout: HANDLE,
    queue: HANDLE,
    section: LPCWSTR,
    root: LPCWSTR,
    flags: u32,
) -> BOOL {
    result(install_files(inf, layout, queue, section, root, flags))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use file_sections::tests::Fixture;

    #[test]
    fn install_files_snapshots_inf_metadata_and_preserves_subqueue_order() {
        let fixture = Fixture::new();
        unsafe {
            let q = SetupOpenFileQueue();
            assert_eq!(
                SetupInstallFilesFromInfSectionA(
                    fixture.inf,
                    NULL,
                    q,
                    b"Install\0".as_ptr(),
                    null(),
                    0
                ),
                TRUE
            );
            let snapshot = with_queue(q, |q| q.clone()).unwrap();
            assert_eq!(snapshot.copies.len(), 3);
            assert_eq!(
                snapshot.copies[0].source,
                format!(r"{}\tree\package\source.dat", fixture.files.root)
            );
            assert_eq!(snapshot.copies[0].target, r"M:\Drivers\Extra\local.bin");
            assert_eq!(snapshot.copies[0].description.as_deref(), Some("Media"));
            assert_eq!(snapshot.copies[0].tagfile.as_deref(), Some("disk.tag"));
            assert_eq!(snapshot.copies[0].style, 0x10_0000);
            assert_eq!(snapshot.copies[2].target, r"M:\Drivers\Base\single.dat");
            assert_eq!(snapshot.deletes[0].as_str(), r"M:\Drivers\Base\old.ini");
            assert_eq!(
                *snapshot.renames[0],
                (
                    r"M:\Drivers\Base\prior.ini".into(),
                    r"M:\Drivers\Base\new.ini".into()
                )
            );
            assert_eq!(SetupCloseFileQueue(q), TRUE);
        }
    }

    #[test]
    fn nodecomp_keeps_the_source_name_for_direct_and_inf_copies() {
        let fixture = Fixture::new();
        unsafe {
            let queue = SetupOpenFileQueue();
            assert_eq!(
                SetupQueueCopyW(
                    queue,
                    null(),
                    null(),
                    to_wide_z(r"R:\pkg\item.ex_").as_ptr(),
                    null(),
                    null(),
                    to_wide_z(r"Q:\dst").as_ptr(),
                    to_wide_z(r"sub\renamed.exe").as_ptr(),
                    SP_COPY_SOURCE_ABSOLUTE | SP_COPY_NODECOMP
                ),
                TRUE
            );
            assert_eq!(
                SetupQueueDefaultCopyA(
                    queue,
                    fixture.inf,
                    b"R:\0".as_ptr(),
                    b"source.dat\0".as_ptr(),
                    b"renamed.dat\0".as_ptr(),
                    SP_COPY_NODECOMP | SP_COPY_SOURCEPATH_ABSOLUTE
                ),
                TRUE
            );
            let files = update_queue(queue, |q| q.copies.clone()).unwrap();
            assert_eq!(files[0].source, r"R:\pkg\item.ex_");
            assert_eq!(files[0].target, r"Q:\dst\sub\item.ex_");
            assert_eq!(files[1].source, r"R:\package\source.dat");
            assert_eq!(files[1].target, r"M:\Drivers\Base\source.dat");
            assert_eq!(SetupCloseFileQueue(queue), TRUE);
        }
    }

    #[test]
    fn bad_inf_entry_does_not_append_partial_queue_operations() {
        let fixture = Fixture::new();
        unsafe {
            let q = SetupOpenFileQueue();
            let root = to_wide_z("D:");
            assert_eq!(
                SetupQueueCopySectionW(
                    q,
                    root.as_ptr(),
                    fixture.inf,
                    NULL,
                    to_wide_z("Broken").as_ptr(),
                    0
                ),
                FALSE
            );
            assert_eq!(
                SetupQueueDefaultCopyA(
                    q,
                    fixture.inf,
                    b"D:\0".as_ptr(),
                    null(),
                    b"to\0".as_ptr(),
                    0
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetupQueueDefaultCopyW(
                    q,
                    fixture.inf,
                    root.as_ptr(),
                    to_wide_z("two.dat").as_ptr(),
                    to_wide_z("other.dat").as_ptr(),
                    0
                ),
                TRUE
            );
            assert_eq!(
                SetupQueueCopySectionA(
                    q,
                    b"Z:\0".as_ptr(),
                    fixture.inf,
                    NULL,
                    b"Copies\0".as_ptr(),
                    0
                ),
                TRUE
            );
            assert_eq!(
                SetupQueueRenameSectionW(q, fixture.inf, NULL, to_wide_z("Moves").as_ptr()),
                TRUE
            );
            assert_eq!(
                SetupQueueDeleteSectionA(q, fixture.inf, NULL, b"Old\0".as_ptr()),
                TRUE
            );
            let snapshot = with_queue(q, |q| q.clone()).unwrap();
            assert_eq!(
                (
                    snapshot.copies.len(),
                    snapshot.renames.len(),
                    snapshot.deletes.len()
                ),
                (3, 1, 1)
            );
            assert_eq!(snapshot.copies[0].source, r"D:\tree\two.dat");
            assert_eq!(snapshot.copies[0].target, r"M:\Drivers\Base\other.dat");
            assert_eq!(SetupCloseFileQueue(q), TRUE);
        }
        let _: unsafe extern "win64" fn(HANDLE, HANDLE, HANDLE, LPCSTR, LPCSTR, u32) -> BOOL =
            SetupInstallFilesFromInfSectionA;
        assert_eq!(
            crate::lookup("setupapi.dll", "SetupInstallFilesFromInfSectionA"),
            Some(SetupInstallFilesFromInfSectionA as *const ())
        );
    }
}
