//! Guest association verb registration. Structures and command formatting
//! from ReactOS sdk/include/reactos/shlwapi_undoc.h and dll/win32/shlwapi/
//! assoc.c (Copyright 2002 Jon Griffiths). No command is executed here.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{accessible, input, null, null_mut, reg, to_wide_z, win32, Key, SHORT_BUFFER};
use crate::types::*;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RawVerb {
    name: LPCWSTR,
    caption: LPCWSTR,
    reserved: LPCWSTR,
    executable: LPCWSTR,
    args: LPCWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::misc::shlwapi) struct Shell {
    verbs: *const RawVerb,
    count: u32,
    default: u32,
}

struct Verb {
    name: String,
    caption: Option<String>,
    command: String,
    kind: DWORD,
    default: bool,
}

impl Verb {
    unsafe fn parse(raw: RawVerb, fallback: &str, default: bool) -> Result<Self, HRESULT> {
        let name = input(raw.name.cast(), true)?.ok_or(E_INVALIDARG)?;
        // A verb denotes one subkey below shell. Never allow a supplied
        // path to replace the parent or delete a different verb's subtree.
        if name.is_empty() || matches!(name.as_str(), "." | "..") || name.contains(['\\', '/']) {
            return Err(E_INVALIDARG);
        }
        let caption = input(raw.caption.cast(), true)?.filter(|s| !s.is_empty());
        let executable = input(raw.executable.cast(), true)?;
        let exe = executable.as_deref().unwrap_or(fallback);
        if exe.is_empty() {
            return Err(E_INVALIDARG);
        }
        let args = input(raw.args.cast(), true)?.filter(|s| !s.is_empty());
        let kind = if exe.contains('%') || args.as_ref().is_some_and(|v| v.contains('%')) {
            2 // REG_EXPAND_SZ. The implicit "%1" alone does not trigger expansion.
        } else {
            1
        };
        let args = args.as_deref().unwrap_or("\"%1\"");
        let command = if exe.contains(' ') && !exe.starts_with('"') {
            format!("\"{exe}\" {args}")
        } else {
            format!("{exe} {args}")
        };
        if name.encode_utf16().count() > 255 || command.encode_utf16().count() >= 1040 {
            return Err(SHORT_BUFFER);
        }
        Ok(Self {
            name,
            caption,
            command,
            kind,
            default,
        })
    }
}

unsafe fn create(root: HANDLE, name: &str) -> Result<Key, HRESULT> {
    let mut key = null_mut();
    let status = reg::registry_create_inheriting(root, to_wide_z(name).as_ptr(), 0x2001f, &mut key);
    if status != 0 {
        Err(win32(status))
    } else {
        Ok(Key(key as usize))
    }
}

unsafe fn set(key: &Key, value: &str, kind: u32) -> Result<(), HRESULT> {
    let data = to_wide_z(value);
    let status = reg::RegSetValueExW(
        key.raw(),
        null(),
        0,
        kind,
        data.as_ptr().cast(),
        (data.len() * 2) as u32,
    );
    if status == 0 {
        Ok(())
    } else {
        Err(win32(status))
    }
}

unsafe fn register(root: HANDLE, exe: LPCWSTR, shell: *const Shell) -> Result<(), HRESULT> {
    if root.is_null() || exe.is_null() || !accessible(shell, 1, false) {
        return Err(E_INVALIDARG);
    }
    let fallback = input(exe.cast(), true)?.ok_or(E_INVALIDARG)?;
    let spec = shell.read_unaligned();
    if spec.count == 0 || !accessible(spec.verbs, spec.count as usize, false) {
        return Err(E_INVALIDARG);
    }
    // Capture all guest data before replacing any old DDE or DelegateExecute
    // keys. Malformed records leave the registration intact.
    let mut verbs = Vec::new();
    for index in 0..spec.count {
        let verb = spec.verbs.add(index as usize).read_unaligned();
        if !verb.name.is_null() {
            verbs.push(Verb::parse(verb, &fallback, spec.default == index)?);
        }
    }
    if verbs.is_empty() {
        return Err(E_INVALIDARG);
    }
    let shell = create(root, "shell")?;
    for verb in verbs {
        let status = reg::RegDeleteTreeW(shell.raw(), to_wide_z(&verb.name).as_ptr());
        if status != 0 && status != err::ERROR_FILE_NOT_FOUND {
            return Err(win32(status));
        }
        let key = create(shell.raw(), &verb.name)?;
        if let Some(caption) = verb.caption {
            set(&key, &caption, 1)?;
        }
        set(&create(key.raw(), "command")?, &verb.command, verb.kind)?;
        if verb.default {
            set(&shell, &verb.name, 1)?;
        }
    }
    Ok(())
}

pub(in crate::misc::shlwapi) unsafe extern "win64" fn AssocMakeShell(
    _reserved: usize,
    root: HANDLE,
    exe: LPCWSTR,
    shell: *const Shell,
) -> HRESULT {
    register(root, exe, shell).map_or_else(|hr| hr, |_| S_OK)
}

// AssocCopyVerbs is scoped to class keys and their shell subtrees. Preserve
// other class metadata and unrelated verbs already on the destination.
pub(in crate::misc::shlwapi) unsafe extern "win64" fn AssocCopyVerbs(
    source: HANDLE,
    destination: HANDLE,
) -> HRESULT {
    if source.is_null() || destination.is_null() {
        return E_INVALIDARG;
    }
    let from = match Key::open(source, "shell") {
        Ok(key) => key,
        Err(hr) => return hr,
    };
    let to = match create(destination, "shell") {
        Ok(key) => key,
        Err(hr) => return hr,
    };
    win32(reg::RegCopyTreeW(from.raw(), null(), to.raw()))
}

#[cfg(test)]
mod tests {
    use super::super::{tests::Keys, HKCU};
    use super::*;

    #[test]
    fn validates_before_replacing_old_verb_and_copies_only_shell_metadata() {
        unsafe {
            let mut keys = Keys::default();
            let src = keys.create(HKCU, r"Software\PortShellVerbSource-e9d4");
            let dest = keys.create(HKCU, r"Software\PortShellVerbCopy-e9d4");
            assert_eq!(
                AssocCopyVerbs(src.raw(), dest.raw()),
                win32(err::ERROR_FILE_NOT_FOUND)
            );
            assert!(dest.child("shell").is_err());
            set(&src, "class name", 1).unwrap();
            set(&dest, "new name", 1).unwrap();
            set(&create(src.raw(), r"shell\open\ddeexec").unwrap(), "old", 1).unwrap();
            let name = to_wide_z("open");
            let edit = to_wide_z("edit");
            let caption = to_wide_z("Edit text");
            let fallback = to_wide_z(r"Q:\My Tool.exe");
            let other = to_wide_z(r"Q:\Editor.exe");
            let args = to_wide_z("/edit %1");
            let verbs = [
                RawVerb {
                    name: name.as_ptr(),
                    ..Default::default()
                },
                RawVerb {
                    name: edit.as_ptr(),
                    caption: caption.as_ptr(),
                    executable: other.as_ptr(),
                    args: args.as_ptr(),
                    ..Default::default()
                },
            ];
            let mut raw = [0xabu8; 18];
            let spec = raw.as_mut_ptr().add(1).cast::<Shell>();
            let invalid = [
                verbs[0],
                RawVerb {
                    name: 1usize as LPCWSTR,
                    ..Default::default()
                },
            ];
            spec.write_unaligned(Shell {
                verbs: invalid.as_ptr(),
                count: 2,
                default: 1,
            });
            assert_eq!(
                AssocMakeShell(0, src.raw(), fallback.as_ptr(), spec),
                E_INVALIDARG
            );
            assert_eq!(
                src.text(r"shell\open\ddeexec", None).as_deref(),
                Some("old")
            );
            spec.write_unaligned(Shell {
                verbs: verbs.as_ptr(),
                count: 2,
                default: 1,
            });
            assert_eq!(AssocMakeShell(0, src.raw(), fallback.as_ptr(), spec), S_OK);
            assert!(src.child(r"shell\open\ddeexec").is_err());
            assert_eq!(AssocCopyVerbs(src.raw(), dest.raw()), S_OK);
            assert_eq!(dest.text("", None).as_deref(), Some("new name"));
            assert_eq!(dest.text("shell", None).as_deref(), Some("edit"));
            assert_eq!(
                dest.text(r"shell\open\command", None).as_deref(),
                Some(r#""Q:\My Tool.exe" "%1""#)
            );
            assert_eq!(dest.text(r"shell\edit", None).as_deref(), Some("Edit text"));
            assert_eq!(
                dest.text(r"shell\edit\command", None).as_deref(),
                Some(r"Q:\Editor.exe /edit %1")
            );
            assert_eq!((raw[0], raw[17]), (0xab, 0xab));
        }
    }
}
