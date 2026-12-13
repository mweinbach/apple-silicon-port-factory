//! Expand just the CopyFiles, DelFiles and RenFiles instructions of an open
//! INF. Queue and disk-space callers share expansion and never run installers.
//! Adapted from Wine 12.0-rc2 dlls/setupapi/install.c, queue.c and
//! include/setupapi.h. Copyright 2002 Alexandre Julliard for CodeWeavers.
//! Header copyright 2000 James Hatheway and 2007 Juan Lang.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::inf::{
    SetupFindFirstLineW, SetupFindNextLine, SetupFindNextMatchLineW, SetupGetFieldCount,
    SetupGetIntField, SetupGetLineCountW, SetupGetStringFieldW, SetupGetTargetPathW,
};
use super::{ERROR_INVALID_DATA, ERROR_INVALID_PARAMETER};
use crate::strings::to_wide_z;
use crate::teb::last_error;
use crate::types::*;
use std::ptr::{null, null_mut};
use std::sync::Arc;

const LINE_NOT_FOUND: u32 = 0xe000_0102;
const SECTION_NOT_FOUND: u32 = 0xe000_0101;
type Api<T> = Result<T, u32>;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Copy,
    Delete,
    Rename,
}

pub(super) enum Action {
    Copy { source: String, flags: u32 },
    Delete,
    Rename { source: String },
}

pub(super) struct File {
    pub directory: Arc<str>,
    pub target: String,
    pub action: Action,
}

pub(super) fn join(dir: &str, file: &str) -> String {
    if dir.is_empty() {
        return file.to_owned();
    }
    if file.is_empty() {
        return dir.to_owned();
    }
    format!(
        "{}\\{}",
        dir.trim_end_matches(['\\', '/']),
        file.trim_start_matches(['\\', '/'])
    )
}

fn error() -> u32 {
    match last_error() {
        0 => ERROR_INVALID_DATA,
        code => code,
    }
}

pub(super) fn text(query: impl FnMut(LPWSTR, u32, *mut u32) -> BOOL) -> Api<String> {
    let mut query = query;
    let mut size = 0;
    if query(null_mut(), 0, &mut size) == FALSE {
        return Err(error());
    }
    if size == 0 {
        return Err(ERROR_INVALID_DATA);
    }
    let mut buf = vec![0u16; size as usize];
    if query(buf.as_mut_ptr(), size, &mut size) == FALSE {
        return Err(error());
    }
    let end = buf
        .iter()
        .position(|&unit| unit == 0)
        .ok_or(ERROR_INVALID_DATA)?;
    Ok(String::from_utf16_lossy(&buf[..end]))
}

pub(super) fn destination(inf: HANDLE, section: Option<&str>) -> Api<Arc<str>> {
    let name = section.map(to_wide_z);
    text(|out, cap, needed| unsafe {
        SetupGetTargetPathW(
            inf,
            null(),
            name.as_ref().map_or(null(), |n| n.as_ptr()),
            out,
            cap,
            needed,
        )
    })
    .map(Arc::from)
}

// INFCONTEXT is two pointers followed by two UINTs. Use the public INF
// functions so that expansion, appended files, and handle validation agree.
struct Line([u8; 24]);

impl Line {
    fn field(&self, index: u32) -> Api<String> {
        text(|out, cap, needed| unsafe {
            SetupGetStringFieldW(self.0.as_ptr(), index, out, cap, needed)
        })
    }

    fn required(&self, index: u32) -> Api<String> {
        let value = self.field(index)?;
        if value.is_empty() {
            Err(ERROR_INVALID_DATA)
        } else {
            Ok(value)
        }
    }

    fn count(&self) -> u32 {
        unsafe { SetupGetFieldCount(self.0.as_ptr()) }
    }

    fn action(&self, kind: Kind, target: &str) -> Api<Action> {
        match kind {
            Kind::Delete => Ok(Action::Delete),
            Kind::Rename => Ok(Action::Rename {
                source: self.required(2)?,
            }),
            Kind::Copy => {
                let count = self.count();
                let mut source = if count >= 2 {
                    self.field(2)?
                } else {
                    String::new()
                };
                if source.is_empty() {
                    source = target.to_owned();
                }
                let mut flags = 0i32;
                if count >= 4
                    && unsafe { SetupGetIntField(self.0.as_ptr(), 4, &mut flags) } == FALSE
                {
                    return Err(error());
                }
                Ok(Action::Copy {
                    source,
                    flags: flags as u32,
                })
            }
        }
    }
}

fn each_line(
    inf: HANDLE,
    section: &str,
    key: Option<&str>,
    mut handle: impl FnMut(&Line) -> Api<()>,
) -> Api<()> {
    if section.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let section = to_wide_z(section);
    let key = key.map(to_wide_z);
    let filter = key.as_ref().map_or(null(), |n| n.as_ptr());
    let mut ctx = Line([0; 24]);
    unsafe {
        let count = SetupGetLineCountW(inf, section.as_ptr());
        if count < 0 {
            return Err(error());
        }
        if count == 0 {
            return Ok(());
        }
        let p = ctx.0.as_mut_ptr();
        let mut found = SetupFindFirstLineW(inf, section.as_ptr(), filter, p);
        while found != FALSE {
            handle(&ctx)?;
            found = if filter.is_null() {
                SetupFindNextLine(p, p)
            } else {
                SetupFindNextMatchLineW(p, filter, p)
            };
        }
        match last_error() {
            LINE_NOT_FOUND => Ok(()),
            _ => Err(error()),
        }
    }
}

// Apply the open INF graph's byte limit to each staged batch. Each
// occurrence of a root or disk description is owned by its queue entry,
// even if the INF only specified that string once.
const MAX_PLAN_BYTES: usize = 64 * 1024 * 1024;

pub(super) fn account_bytes(total: &mut usize, additional: usize) -> Api<()> {
    *total = total
        .checked_add(additional)
        .filter(|&n| n <= MAX_PLAN_BYTES)
        .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
    Ok(())
}

#[derive(Default)]
struct Plan {
    entries: Vec<File>,
    bytes: usize,
}

impl Plan {
    fn push(&mut self, file: File) -> Api<()> {
        // Repeated section references can multiply a small INF into an
        // unbounded plan. Apply the open INF graph's memory and entry bounds.
        let source = match &file.action {
            Action::Copy { source, .. } | Action::Rename { source } => source.len(),
            Action::Delete => 0,
        };
        if self.entries.len() >= (1 << 20) {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        account_bytes(
            &mut self.bytes,
            file.directory.len() + file.target.len() + source,
        )?;
        self.entries
            .try_reserve(1)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        self.entries.push(file);
        Ok(())
    }

    fn section(&mut self, inf: HANDLE, list: HANDLE, name: &str, kind: Kind) -> Api<()> {
        let list = if list.is_null() { inf } else { list };
        let mut dirs = if inf.is_null() { list } else { inf };
        if dirs != list {
            let section = to_wide_z("DestinationDirs");
            if unsafe { SetupGetLineCountW(dirs, section.as_ptr()) } < 0 {
                if last_error() != SECTION_NOT_FOUND {
                    return Err(error());
                }
                dirs = list;
            }
        }
        let directory = destination(dirs, Some(name))?;
        each_line(list, name, None, |line| {
            let target = line.required(1)?;
            let action = line.action(kind, &target)?;
            self.push(File {
                directory: directory.clone(),
                target,
                action,
            })
        })
    }
}

pub(super) fn section(inf: HANDLE, list: HANDLE, name: &str, kind: Kind) -> Api<Vec<File>> {
    let mut plan = Plan::default();
    plan.section(inf, list, name, kind)?;
    Ok(plan.entries)
}

pub(super) fn install(inf: HANDLE, name: &str, renames: bool) -> Api<Vec<File>> {
    let mut plan = Plan::default();
    for (key, kind) in [
        ("CopyFiles", Kind::Copy),
        ("DelFiles", Kind::Delete),
        ("RenFiles", Kind::Rename),
    ] {
        if !renames && kind == Kind::Rename {
            continue;
        }
        each_line(inf, name, Some(key), |line| {
            for index in 1..=line.count() {
                let field = line.required(index)?;
                if kind == Kind::Copy && field.starts_with('@') {
                    let single = &field[1..];
                    if single.is_empty() {
                        return Err(ERROR_INVALID_DATA);
                    }
                    plan.push(File {
                        directory: destination(inf, None)?,
                        target: single.to_owned(),
                        action: Action::Copy {
                            source: single.to_owned(),
                            flags: 0,
                        },
                    })?;
                } else {
                    plan.section(inf, NULL, &field, kind)?;
                }
            }
            Ok(())
        })?;
    }
    Ok(plan.entries)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::misc::setupapi::{SetupCloseInfFile, SetupOpenInfFileW, SetupSetDirectoryIdW};
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Shared by the INF and compression tests. Scope the guest mount and
    // each generated input to one test, without mutating any system paths.
    pub(crate) struct TestMount {
        pub root: String,
        dir: std::path::PathBuf,
        files: Vec<std::path::PathBuf>,
        _mount: crate::path::tests::ScopedMountGuard,
    }

    impl TestMount {
        pub fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(1);
            let nonce = NEXT.fetch_add(1, Ordering::Relaxed);
            let root = format!(r"S:\SetupOps{nonce}");
            let dir =
                std::env::temp_dir().join(format!("pf-setup-ops-{}-{nonce}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            Self {
                _mount: crate::path::tests::scoped_mount_for_test(&root, &dir),
                dir,
                root,
                files: Vec::new(),
            }
        }

        pub fn write(&mut self, name: &str, bytes: &[u8]) -> String {
            use std::io::Write;
            assert!(!name.contains(['/', '\\']));
            let path = self.dir.join(name);
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap();
            self.files.push(path);
            file.write_all(bytes).unwrap();
            join(&self.root, name)
        }
    }

    impl Drop for TestMount {
        fn drop(&mut self) {
            for path in &self.files {
                let _ = std::fs::remove_file(path);
            }
            let _ = std::fs::remove_dir(&self.dir);
        }
    }

    pub(crate) struct Fixture {
        pub inf: HANDLE,
        pub files: TestMount,
    }

    impl Fixture {
        pub fn new() -> Self {
            let mut fixture = Self {
                inf: INVALID_HANDLE_VALUE,
                files: TestMount::new(),
            };
            let data = r#"[Version]
Signature="$Windows NT$"
[DestinationDirs]
DefaultDestDir=32769,Base
Copies=32769,Extra
[Install]
CopyFiles=Copies,@single.dat
DelFiles=Old
RenFiles=Moves
[Copies]
local.bin,source.dat,,0x2000
two.dat
[Old]
old.ini
[Moves]
new.ini,prior.ini
[Broken]
ok.dat
,missing
[UnknownSize]
single.dat
unknown.dat
[SourceDisksNames]
1="Media",disk.tag,,tree
[SourceDisksFiles]
source.dat=1,package,4097
two.dat=1,,5
single.dat=1,,1
"#;
            let name = to_wide_z(&fixture.files.write("fixture.inf", data.as_bytes()));
            unsafe {
                fixture.inf = SetupOpenInfFileW(name.as_ptr(), null(), 2, null_mut());
                assert_ne!(fixture.inf, INVALID_HANDLE_VALUE, "{}", last_error());
                assert_eq!(
                    SetupSetDirectoryIdW(fixture.inf, 32769, to_wide_z(r"M:\Drivers").as_ptr()),
                    TRUE
                );
            }
            fixture
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            if self.inf != INVALID_HANDLE_VALUE {
                SetupCloseInfFile(self.inf);
            }
        }
    }

    #[test]
    fn a_repeated_path_cannot_overflow_the_expanded_section_size() {
        let mut plan = Plan {
            entries: vec![],
            bytes: MAX_PLAN_BYTES - 3,
        };
        let entry = || File {
            directory: Arc::from("C:"),
            target: "x".into(),
            action: Action::Delete,
        };
        assert!(plan.push(entry()).is_ok());
        assert_eq!(plan.push(entry()), Err(err::ERROR_NOT_ENOUGH_MEMORY));
        assert_eq!(
            account_bytes(&mut plan.bytes, usize::MAX),
            Err(err::ERROR_NOT_ENOUGH_MEMORY)
        );
        assert_eq!((plan.entries.len(), plan.bytes), (1, MAX_PLAN_BYTES));
    }

    #[test]
    fn install_expansion_preserves_source_renames_and_directory_ids() {
        let fixture = Fixture::new();
        let files = install(fixture.inf, "Install", true).unwrap();
        assert_eq!(files.len(), 5);
        assert_eq!(&*files[0].directory, r"M:\Drivers\Extra");
        assert_eq!(files[0].target, "local.bin");
        assert!(
            matches!(&files[0].action, Action::Copy {source, flags} if source == "source.dat" && *flags == 0x2000)
        );
        assert_eq!(&*files[2].directory, r"M:\Drivers\Base");
        assert_eq!(files[2].target, "single.dat");
        assert!(matches!(&files[3].action, Action::Delete));
        assert!(matches!(&files[4].action, Action::Rename {source} if source == "prior.ini"));
        assert_eq!(files[4].target, "new.ini");
        assert!(section(fixture.inf, NULL, "Broken", Kind::Copy).is_err());
        assert!(install(fixture.inf, "Absent", true).is_err());
    }
}
