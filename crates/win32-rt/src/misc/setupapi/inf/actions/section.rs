//! INF installation orchestrates staged guest queue operations, registry
//! changes, and the optional services section. No installer DLL is loaded.
//! Adapted from Wine 12.0-rc2 dlls/setupapi/install.c, copyright 2002
//! Alexandre Julliard for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::types::err::{ERROR_ACCESS_DENIED, ERROR_NOT_SUPPORTED};
use std::collections::HashSet;

const FILES: u32 = 0x10;
const REGISTRY: u32 = 4;
const ALL: u32 = 0x3ff;
const SINGLE_SECTION: u32 = 0x10000;
const REGISTER_CALLBACK_AWARE: u32 = 0x80000;

struct OwnedQueue(HANDLE);
impl Drop for OwnedQueue {
    fn drop(&mut self) {
        unsafe {
            SetupCloseFileQueue(self.0);
        }
    }
}

#[derive(Default)]
pub(in super::super::super) struct Plan {
    files: Option<OwnedQueue>,
    registry: Vec<registry::Change>,
}

impl Plan {
    pub(in super::super::super) fn parse(
        inf: HANDLE,
        section: &str,
        flags: u32,
        relative: HANDLE,
        source: Option<&str>,
        style: u32,
    ) -> Api<Self> {
        if flags & !(ALL | 0xf0000) != 0 {
            return Err(ERROR_INVALID_FLAGS);
        }
        let mut plan = Self::default();
        let mut pending = vec![section.to_owned()];
        let mut seen = HashSet::new();
        let mut bytes = 0;
        while let Some(section) = pending.pop() {
            if !seen.insert(section.to_ascii_lowercase()) {
                continue;
            }
            if seen.len() > 256 {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            let section_rows = rows(inf, &section)?;
            for row in &section_rows {
                let unsupported = match row.key.to_ascii_lowercase().as_str() {
                    "logconf" => 1,
                    "updateinis" | "updateinifields" => 2,
                    "ini2reg" => 8,
                    "bitreg" => 0x20,
                    "registerdlls" | "winefakedlls" => 0x40,
                    "unregisterdlls" => 0x80,
                    "profileitems" => 0x100,
                    "copyinf" => 0x200,
                    "needs" if flags & SINGLE_SECTION == 0 => {
                        for name in row.fields.iter().rev() {
                            file_sections::account_bytes(&mut bytes, name.len() + 32)?;
                            pending.push(name.clone());
                        }
                        0
                    }
                    "include" if flags & SINGLE_SECTION == 0 => {
                        // Already appended INFs are supported. Do not mutate
                        // a caller's open graph by implicitly appending one.
                        let list = files(inf)?;
                        for name in &row.fields {
                            if !list.iter().any(|f| {
                                f.filename
                                    .rsplit('\\')
                                    .next()
                                    .is_some_and(|s| s.eq_ignore_ascii_case(name))
                            }) {
                                return Err(ERROR_NOT_SUPPORTED);
                            }
                        }
                        0
                    }
                    _ => 0,
                };
                if flags & unsupported != 0 {
                    return Err(ERROR_NOT_SUPPORTED);
                }
            }
            if flags & REGISTRY != 0 {
                plan.registry
                    .extend(registry::collect(inf, &section_rows, relative)?);
            }
            if flags & FILES != 0 {
                let q = plan
                    .files
                    .get_or_insert_with(|| OwnedQueue(unsafe { SetupOpenFileQueue() }));
                let name = to_wide_z(&section);
                let src = source.map(to_wide_z);
                if unsafe {
                    SetupInstallFilesFromInfSectionW(
                        inf,
                        NULL,
                        q.0,
                        name.as_ptr(),
                        src.as_ref().map_or(null(), |s| s.as_ptr()),
                        style,
                    )
                } == FALSE
                {
                    return Err(last_error());
                }
            }
        }
        Ok(plan)
    }

    pub(in super::super::super) unsafe fn apply(
        self,
        owner: HWND,
        wide: bool,
        callback: usize,
        context: LPVOID,
    ) -> Api<()> {
        if let Some(q) = self.files {
            let commit = if wide {
                SetupCommitFileQueueW
            } else {
                SetupCommitFileQueueA
            };
            if commit(owner, q.0, callback, context) == FALSE {
                return Err(last_error());
            }
        }
        for change in self.registry {
            change.apply()?;
        }
        Ok(())
    }
}

struct Relative(HANDLE);
impl Drop for Relative {
    fn drop(&mut self) {
        unsafe {
            crate::advapi32::RegCloseKey(self.0);
        }
    }
}

unsafe fn install<T: Unit>(
    owner: HWND,
    inf: HANDLE,
    section: *const T,
    flags: u32,
    root: HANDLE,
    source: *const T,
    style: u32,
    callback: usize,
    context: LPVOID,
    set: HANDLE,
    device: *const u8,
) -> Api<()> {
    let section = name(section)?;
    if (flags & REGISTER_CALLBACK_AWARE != 0 && callback == 0) || set.is_null() != device.is_null()
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if callback != 0 && !crate::kernel32::threadpool::valid_callback(callback) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let source = if source.is_null() || flags & FILES == 0 {
        None
    } else {
        Some(T::input(source).ok_or(ERROR_INVALID_PARAMETER)?)
    };
    let mut opened = None;
    if !set.is_null() {
        match devices::entry(set, device, false)? {
            DevEntry::Guest(node, _) if node.present() => {}
            _ => return Err(ERROR_ACCESS_DENIED),
        }
        if flags & REGISTRY != 0 {
            let key = SetupDiOpenDevRegKey(set, device, 1, 0, 1, 0x2001f);
            if key == INVALID_HANDLE_VALUE {
                return Err(last_error());
            }
            opened = Some(Relative(key));
        }
    }
    let relative = opened.as_ref().map_or(root, |k| k.0);
    Plan::parse(inf, &section, flags, relative, source.as_deref(), style)?.apply(
        owner,
        std::mem::size_of::<T>() == 2,
        callback,
        context,
    )
}

unsafe fn command<T: Unit>(owner: HWND, command: *const T) -> Api<()> {
    let command = name(command)?;
    let (base, rest) = command.split_once(' ').ok_or(ERROR_INVALID_PARAMETER)?;
    let (mode, path) = rest
        .trim_start()
        .split_once(' ')
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let path = path.trim_start();
    if path.is_empty() || path.contains('"') || base.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    match mode.parse::<u32>() {
        Ok(0 | 128) => {}
        Ok(1..=4 | 129..=132) => return Err(ERROR_NOT_SUPPORTED), // requires reboot policy
        _ => return Err(ERROR_INVALID_PARAMETER),
    }
    let file = OpenInf::open(path)?;
    let section = file.actual(base)?;
    for row in rows(file.0, &section)? {
        if row.key.eq_ignore_ascii_case("Include") {
            for include in row.fields {
                if !store::component(&include) || !include.to_ascii_lowercase().ends_with(".inf") {
                    return Err(ERROR_INVALID_DATA);
                }
                if SetupOpenAppendInfFileW(to_wide_z(&include).as_ptr(), file.0, null_mut())
                    == FALSE
                {
                    return Err(last_error());
                }
            }
        }
    }
    let actions = Plan::parse(file.0, &section, ALL, NULL, None, 4)?;
    let service = match services::Plan::parse(file.0, &format!("{section}.Services"), 0, false) {
        Err(SECTION_NOT_FOUND) => None,
        other => Some(other?),
    };
    actions.apply(owner, true, 0, NULL)?;
    if let Some(plan) = service {
        plan.apply()?;
    }
    Ok(())
}

macro_rules! section_api {
    ($apply:ident,$cmd:ident,$text:ty) => {
        pub unsafe extern "win64" fn $apply(
            owner: HWND,
            inf: HANDLE,
            section: $text,
            flags: u32,
            relative: HANDLE,
            source: $text,
            style: u32,
            callback: usize,
            context: LPVOID,
            set: HANDLE,
            device: *const u8,
        ) -> BOOL {
            result(install(
                owner, inf, section, flags, relative, source, style, callback, context, set, device,
            ))
        }
        pub unsafe extern "win64" fn $cmd(
            owner: HWND,
            _module: HINSTANCE,
            line: $text,
            _show: i32,
        ) {
            if let Err(code) = command(owner, line) {
                log::warn!("InstallHinfSection failed with Win32 error {code:#x}");
                set_err(code);
            } else {
                set_err(0)
            }
        }
    };
}
section_api!(SetupInstallFromInfSectionA, InstallHinfSectionA, LPCSTR);
section_api!(SetupInstallFromInfSectionW, InstallHinfSectionW, LPCWSTR);
pub use self::InstallHinfSectionA as InstallHinfSection;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCloseKey, RegDeleteTreeW, RegOpenKeyExW, RegQueryValueExW};
    use file_sections::tests::TestMount;
    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;

    #[test]
    fn guest_install_from_inf_preflights_then_copies_and_publishes_registry_data() {
        let mut mount = TestMount::new();
        let key = format!(
            r"Software\SetupApiTests\{}",
            mount.root.rsplit('\\').next().unwrap()
        );
        let src = mount.write("source", b"copied bytes");
        let dst = mount.write("copy", b"old bytes");
        let inf_text = format!(
            r#"[Version]
Signature="$Windows NT$"
[DestinationDirs]
DefaultDestDir=32769
[Install]
CopyFiles=Files
AddReg=Values
[Files]
copy,source
[Values]
HKCU,{key},counter,0x10001,0xfedcba98
HKCU,{key},list,0x10000,left,right
HKCU,{key},list,0x10008,RIGHT,extra
[Malformed]
CopyFiles=Files
AddReg=Bad
[Bad]
HKCU,{key},wrong,0x10001,nan
[Uninstall]
DelReg=Delete
[Delete]
HKCU,{key}
"#
        );
        let path = mount.write("sample.inf", inf_text.as_bytes());
        let inf = OpenInf::open(&path).unwrap();
        let read = |name: &str| std::fs::read(crate::path::to_host(name).unwrap()).unwrap();
        unsafe {
            let wide_key = to_wide_z(&key);
            let mut hkey = null_mut();
            assert_eq!(RegOpenKeyExW(HKCU, wide_key.as_ptr(), 0, 1, &mut hkey), 2);
            assert_eq!(
                SetupSetDirectoryIdW(inf.0, 32769, to_wide_z(&mount.root).as_ptr()),
                TRUE
            );
            let run = |name: &str| {
                SetupInstallFromInfSectionW(
                    NULL,
                    inf.0,
                    to_wide_z(name).as_ptr(),
                    FILES | REGISTRY,
                    NULL,
                    null(),
                    0,
                    0,
                    NULL,
                    NULL,
                    null(),
                )
            };
            assert_eq!(run("Malformed"), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_DATA);
            assert_eq!(read(&dst), b"old bytes");
            assert_eq!(run("Install"), TRUE);
            assert_eq!(read(&dst), read(&src));
            assert_eq!(RegOpenKeyExW(HKCU, wide_key.as_ptr(), 0, 1, &mut hkey), 0);
            let mut raw = [0xccu8; 96];
            for (name, kind, bytes) in [
                ("counter", 4, 0xfedcba98u32.to_le_bytes().to_vec()),
                (
                    "list",
                    7,
                    "left\0right\0extra\0\0"
                        .encode_utf16()
                        .flat_map(u16::to_le_bytes)
                        .collect(),
                ),
            ] {
                let (mut ty, mut n) = (0, raw.len() as u32);
                assert_eq!(
                    RegQueryValueExW(
                        hkey,
                        to_wide_z(name).as_ptr(),
                        null_mut(),
                        &mut ty,
                        raw.as_mut_ptr(),
                        &mut n
                    ),
                    0
                );
                assert_eq!((ty, n as usize), (kind, bytes.len()));
                assert_eq!(&raw[..n as usize], bytes.as_slice());
            }
            RegCloseKey(hkey);
            let cmd = format!("Uninstall 128 {path}\0");
            InstallHinfSection(NULL, NULL, cmd.as_ptr(), 0);
            assert_eq!(last_error(), 0);
            assert_eq!(RegOpenKeyExW(HKCU, wide_key.as_ptr(), 0, 1, &mut hkey), 2);
            assert_eq!(RegDeleteTreeW(HKCU, wide_key.as_ptr()), 2);
        }
    }
}
