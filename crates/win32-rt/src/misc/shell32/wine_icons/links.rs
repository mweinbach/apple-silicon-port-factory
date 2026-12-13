//! Read-only icon locations in Shell Links and customized folders.
//!
//! Adapted from Wine 12.0-rc2 dlls/shell32/{folders,shlfolder,shelllink}.c and
//! include/shlobj.h. Copyright 1997 Marcus Meissner, 1998–2002 Juergen Schmied,
//! 2005 Mike McCormack and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later.
//!
//! MS-SHLLINK sections 2.1 through 2.5 define the binary layout.
//! https://learn.microsoft.com/openspecs/windows_protocols/ms-shllink/747629b3-b5be-452a-8101-b9a2ec49978c
//! No target, working directory, command, network path or code is resolved.

use super::*;
use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Component;

const HEADER: usize = 0x4c;
const SHELL_LINK: Guid = guid("00021401-0000-0000-c000-000000000046");
const MAX_LINK: usize = 1024 * 1024;
const HAS_TARGET_IDLIST: u32 = 1;
const HAS_LINK_INFO: u32 = 2;
const HAS_ICON_LOCATION: u32 = 0x40;
const IS_UNICODE: u32 = 0x80;
const HAS_EXP_ICON: u32 = 0x4000;

fn word(bytes: &[u8]) -> Option<usize> {
    Some(u16::from_le_bytes(bytes.get(..2)?.try_into().ok()?) as usize)
}

fn dword(bytes: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))
}

fn decode(bytes: &[u8], wide: bool, terminated: bool) -> Option<String> {
    let mut units = if wide {
        if bytes.len() % 2 != 0 || bytes.len() > 2 * MAX_PATH {
            return None;
        }
        bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect::<Vec<_>>()
    } else {
        if bytes.len() > MAX_PATH {
            return None;
        }
        let bytes = if terminated {
            &bytes[..=bytes.iter().position(|&c| c == 0)?]
        } else {
            bytes
        };
        // The runtime ACP is UTF-8. Reject invalid data before any path
        // lookup, including bytes that might otherwise become separators.
        std::str::from_utf8(bytes).ok()?.encode_utf16().collect()
    };
    if terminated {
        units.truncate(units.iter().position(|&c| c == 0)?);
    } else if units.last() == Some(&0) {
        // Wine's Stream_WriteString counts one trailing terminator,
        // while MS-SHLLINK StringData normally excludes it.
        units.pop();
    }
    if units.contains(&0) || units.len() >= MAX_PATH {
        return None;
    }
    String::from_utf16(&units).ok()
}

fn parse(bytes: &[u8]) -> Option<(String, i32)> {
    let (hdr, mut data) = bytes.split_at_checked(HEADER)?;
    if bytes.len() > MAX_LINK || dword(hdr)? != HEADER as u32 || hdr[4..20] != SHELL_LINK.to_bytes()
    {
        return None;
    }
    let flags = dword(&hdr[20..])?;
    if flags & (HAS_ICON_LOCATION | HAS_EXP_ICON) == 0 {
        return None;
    }
    let index = dword(&hdr[56..])? as i32;
    if flags & HAS_TARGET_IDLIST != 0 {
        let len = word(data)?;
        let (mut items, rest) = data[2..].split_at_checked(len)?;
        // An item length includes its own USHORT. Only skip the bounded
        // list. No namespace object can be instantiated from its contents.
        while items.len() > 2 {
            let count = word(items)?;
            if count < 2 {
                return None;
            }
            items = items.get(count..)?;
        }
        if items != [0, 0] {
            return None;
        }
        data = rest;
    }
    if flags & HAS_LINK_INFO != 0 {
        let len = dword(data)? as usize;
        let (info, rest) = data.split_at_checked(len)?;
        let header = dword(info.get(4..)?)? as usize;
        if header > len || (header != 0x1c && header < 0x24) {
            return None;
        }
        // LinkInfo offsets describe targets and volumes. None are needed
        // to locate the separate icon field, so never follow them.
        data = rest;
    }
    let wide = flags & IS_UNICODE != 0;
    let mut icon = None;
    // NAME_STRING, RELATIVE_PATH, WORKING_DIR, COMMAND_LINE_ARGUMENTS,
    // ICON_LOCATION, in that order. Skip the first four without decoding.
    for bit in [4, 8, 16, 32, HAS_ICON_LOCATION] {
        if flags & bit == 0 {
            continue;
        }
        let n = word(data)? * if wide { 2 } else { 1 };
        let (field, rest) = data[2..].split_at_checked(n)?;
        if bit == HAS_ICON_LOCATION {
            icon = Some(decode(field, wide, false)?);
        }
        data = rest;
    }
    let mut env_icon = None;
    loop {
        let len = dword(data)? as usize;
        if len == 0 {
            if data.len() != 4 {
                return None;
            }
            break;
        }
        let (block, rest) = data.split_at_checked(len)?;
        let signature = dword(block.get(4..)?)?;
        if signature == 0xa0000007 && flags & HAS_EXP_ICON != 0 {
            if len != 0x314 || env_icon.is_some() {
                return None;
            }
            let utf16 = decode(&block[268..], true, true)?;
            env_icon = Some(if utf16.is_empty() {
                decode(&block[8..268], false, true)?
            } else {
                utf16
            });
        }
        data = rest;
    }
    let icon = icon.filter(|s| !s.is_empty()).or(env_icon)?;
    (!icon.is_empty()).then_some((icon, index))
}

pub(super) fn is_link(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("lnk"))
}

fn valid_component(s: &str) -> bool {
    if s.is_empty()
        || s.ends_with([' ', '.'])
        || s.encode_utf16().count() > 255
        || s.chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*%"#.contains(c))
    {
        return false;
    }
    let stem = s
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
    ) && !matches!(
        stem.as_bytes(),
        [b'C', b'O', b'M', b'0'..=b'9'] | [b'L', b'P', b'T', b'0'..=b'9']
    )
}

fn local_name(name: &str) -> bool {
    matches!(name.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic())
        && name[3..].split('\\').all(valid_component)
}

fn icon_name(value: &str) -> Option<String> {
    let mut name = value.replace('/', "\\");
    // Only fixed Windows directory macros are meaningful here. In
    // particular, a substituted value cannot introduce a second drive,
    // an NT device prefix, an alternate stream or a network provider.
    for var in ["%SystemRoot%", "%windir%"] {
        if name
            .get(..var.len())
            .is_some_and(|v| v.eq_ignore_ascii_case(var))
            && name.as_bytes().get(var.len()) == Some(&b'\\')
        {
            let (windows, _) = SYSTEM_DIR.rsplit_once('\\')?;
            name.replace_range(..var.len(), windows);
            break;
        }
    }
    if name.eq_ignore_ascii_case("shell32.dll") {
        name = shell_dll();
    }
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    (local_name(&name)
        && name.encode_utf16().count() < MAX_PATH
        && matches!(ext.as_str(), "ico" | "exe" | "dll" | "icl" | "scr" | "cpl"))
    .then_some(name)
}

// Reject the host-root alias and resolve only through a configured
// guest mount. Canonicalize the trusted anchor, never the guest suffix.
// O_NOFOLLOW_ANY covers every component in the actual open operation.
fn local_file(name: &str) -> std::io::Result<File> {
    let denied = || Error::from(ErrorKind::PermissionDenied);
    if !local_name(name) {
        return Err(denied());
    }
    let (_, root) = super::super::wine_paths::local_mount(name).map_err(|error| {
        if error == err::ERROR_PATH_NOT_FOUND {
            Error::from(ErrorKind::NotFound)
        } else {
            denied()
        }
    })?;
    let anchor = root.canonicalize()?;
    if anchor.parent().is_none() || crate::path::is_host_private_keystore_path(&anchor) {
        return Err(denied());
    }
    let host = crate::path::to_host(name).ok_or_else(denied)?;
    let suffix = host.strip_prefix(&root).map_err(|_| denied())?;
    if !suffix
        .components()
        .all(|v| matches!(v, Component::Normal(_)))
    {
        return Err(denied());
    }
    let anchored = anchor.join(suffix);
    if crate::path::is_host_private_keystore_path(&anchored) {
        return Err(denied());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(anchored)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(denied());
    }
    Ok(file)
}

fn source_name(path: &str) -> Option<String> {
    let mut name = path.replace('/', "\\");
    if !local_name(&name) {
        if !name.split('\\').all(valid_component) {
            return None;
        }
        name = crate::path::absolute(&name);
    }
    local_name(&name).then_some(name)
}

// folders.c checks the CLSID and then CLSID2 if no icon was specified.
// Support Wine's direct class-name lookup and the SDK's CLSID subkey.
// Read only DefaultIcon data. Never bind a class, follow a handler or
// expand an environment value supplied by an arbitrary guest profile.
// https://learn.microsoft.com/windows/win32/com/defaulticon
fn folder_class_location(class: &str) -> Option<(String, i32)> {
    let id = handlers::class_id(class)?;
    let guid = unsafe { crate::misc::guid_string(id.as_ptr()) };
    for key in [
        format!(r"{guid}\DefaultIcon"),
        format!(r"CLSID\{guid}\DefaultIcon"),
    ] {
        // RRF_NOEXPAND | RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ. The same
        // fixed directory substitutions apply to both profile and registry.
        let Some(raw) = registry_string(HKCR, &key, "", 0x1000_0006) else {
            continue;
        };
        let (value, index) = split_icon_location(&raw)?;
        let file = icon_name(value)?;
        Library::open(&file)?;
        return Some((file, index));
    }
    None
}

// https://learn.microsoft.com/windows/win32/shell/how-to-customize-folders-with-desktop-ini
// Desktop.ini paths are relative to the decorated directory. Permit a
// single leading .\ and ordinary descendants, never a parent or device.
pub(super) unsafe fn folder_location(path: &str) -> Option<(String, i32)> {
    use crate::kernel32::file;
    let dir = source_name(path.trim_end_matches(['\\', '/']))?;
    let attrs = file::GetFileAttributesW(to_wide_z(&dir).as_ptr());
    if attrs == file::INVALID_FILE_ATTRIBUTES
        || attrs & file::FILE_ATTRIBUTE_DIRECTORY == 0
        || attrs & (file::FILE_ATTRIBUTE_SYSTEM | file::FILE_ATTRIBUTE_READONLY) == 0
    {
        return None;
    }
    let profile = local_file(&format!(r"{dir}\desktop.ini")).ok()?;
    folder_profile_location(&dir, &profile)
}

fn folder_profile_location(dir: &str, profile: &File) -> Option<(String, i32)> {
    // A folder update can replace desktop.ini while we resolve the icon.
    // Decode one bounded snapshot of the validated file, including both
    // fallback class IDs. No profile lock crosses a registry or icon read.
    let (icon, classes) = super::super::wine_folders::folder_icon_metadata(profile);
    let Some((raw, index)) = icon else {
        return classes
            .iter()
            .flatten()
            .find_map(|class| folder_class_location(class));
    };
    let name = raw.replace('/', "\\");
    let file = if name.starts_with('%') || local_name(&name) {
        icon_name(&name)?
    } else {
        let suffix = name.strip_prefix(".\\").unwrap_or(&name);
        if !suffix.split('\\').all(valid_component) {
            return None;
        }
        icon_name(&format!(r"{dir}\{suffix}"))?
    };
    Library::open(&file)?;
    Some((file, index))
}

pub(super) fn location(path: &str) -> Option<(String, i32)> {
    let name = source_name(path)?;
    if !is_link(&name) {
        return None;
    }
    let file = local_file(&name).ok()?;
    let len = usize::try_from(file.metadata().ok()?.len()).ok()?;
    if !(HEADER..=MAX_LINK).contains(&len) {
        return None;
    }
    let mut bytes = Vec::with_capacity(len);
    file.take((len + 1) as u64).read_to_end(&mut bytes).ok()?;
    if bytes.len() != len {
        return None;
    }
    let (icon, index) = parse(&bytes)?;
    let icon = icon_name(&icon)?;
    // Also check the actual resource before exposing its location.
    Library::open(&icon)?;
    Some((icon, index))
}

enum Library {
    Disk(File, String),
    Builtin,
}

impl Library {
    fn open(name: &str) -> Option<Self> {
        let name = icon_name(name)?;
        match local_file(&name) {
            Ok(file) => Some(Self::Disk(file, name)),
            Err(e)
                if e.kind() == ErrorKind::NotFound && name.eq_ignore_ascii_case(&shell_dll()) =>
            {
                Some(Self::Builtin)
            }
            Err(_) => None,
        }
    }

    unsafe fn icon(&self, index: i32, w: i32, h: i32) -> Option<Icon> {
        let handle = match self {
            Self::Disk(file, name) => cursor::file_icon(file, name, index, w, h)?,
            Self::Builtin => {
                let mut handle = 0;
                if extract_builtin_icons(index, w, h, &mut handle, null_mut(), 1, 0) != 1 {
                    return None;
                }
                handle
            }
        };
        (handle != 0).then_some(Icon(handle))
    }
}

pub(super) unsafe fn prepare(
    images: &ShellImages,
    file: &str,
    key: &CacheKey,
) -> Option<[Icon; LIST_COUNT]> {
    let library = Library::open(file)?;
    images.prepare_with(key, |w, h| library.icon(key.index, w, h))
}

pub(super) unsafe fn resolve(
    images: &ShellImages,
    file: &str,
    index: i32,
    style: IconStyle,
    shortcut: bool,
) -> Option<(i32, ImageEntry)> {
    let library = Library::open(file)?;
    let key = CacheKey::new(file, index, style, shortcut);
    let entry = ImageEntry::Metadata(key.clone());
    let pos = images.resolve_entry(&entry, || {
        images.prepare_with(&key, |w, h| library.icon(index, w, h))
    })?;
    Some((pos, entry))
}

// IExtractIcon::Extract can run after the original link or icon path
// changed. Validate and pin the requested local library afresh. Publish
// neither result if either member of the requested pair cannot be made.
pub(super) unsafe fn extract(
    file: *const u8,
    wide: bool,
    index: i32,
    large: *mut usize,
    small: *mut usize,
    size: u32,
) -> HRESULT {
    if !separate_outputs(large, small) {
        return E_INVALIDARG;
    }
    let Some(name) = icon_path(file, wide, MAX_PATH) else {
        return E_FAIL;
    };
    let Some(library) = Library::open(&name) else {
        return E_FAIL;
    };
    let (lo, hi) = icon_pair_sizes(size);
    let mut big = Icon::default();
    let mut little = Icon::default();
    if !large.is_null() || small.is_null() {
        let Some(icon) = library.icon(index, lo, lo) else {
            return E_FAIL;
        };
        big = icon;
    }
    if !small.is_null() {
        let Some(icon) = library.icon(index, hi, hi) else {
            return E_FAIL;
        };
        little = icon;
    }
    big.publish(large);
    little.publish(small);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::shell32::SHGetFileInfoW;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn header(flags: u32, index: i32) -> Vec<u8> {
        let mut result = vec![0u8; HEADER];
        result[0..4].copy_from_slice(&(HEADER as u32).to_le_bytes());
        result[4..20].copy_from_slice(&[1, 20, 2, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
        result[20..24].copy_from_slice(&flags.to_le_bytes());
        result[56..60].copy_from_slice(&index.to_le_bytes());
        result[60] = 1; // SW_SHOWNORMAL
        result
    }

    fn sample(name: &str, index: i32, wide: bool) -> Vec<u8> {
        let mut bytes = header(if wide { 0xff } else { 0x7f }, index);
        // A three-byte item and a two-byte terminal. Deliberately leave
        // LinkInfo, the strings and later fields at odd byte offsets.
        bytes.extend([5, 0, 3, 0, 0x80, 0, 0]);
        bytes.extend(29u32.to_le_bytes());
        bytes.extend(28u32.to_le_bytes());
        bytes.extend([0; 16]);
        bytes.extend(28u32.to_le_bytes());
        bytes.push(0);
        for text in ["name", r"..\unused.exe", "unused", "--ignored", name] {
            if wide {
                bytes.extend((text.encode_utf16().count() as u16).to_le_bytes());
                bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
            } else {
                bytes.extend((text.len() as u16).to_le_bytes());
                bytes.extend(text.as_bytes());
            }
        }
        bytes.extend([0; 4]);
        bytes
    }

    #[test]
    fn counted_icon_location_ignores_target_and_rejects_truncated_or_ambiguous_data() {
        for wide in [false, true] {
            let text = r"Q:\icons\样本.ico";
            let mut bytes = sample(text, -8240, wide);
            assert_eq!(parse(&bytes), Some((text.to_owned(), -8240)));
            for len in 0..bytes.len() {
                assert!(parse(&bytes[..len]).is_none(), "prefix of length {len}");
            }
            assert_eq!(
                parse(&sample(&(text.to_owned() + "\0"), 2, wide)),
                Some((text.to_owned(), 2))
            );
            assert!(parse(&sample("abc\0xyz", 2, wide)).is_none());
            bytes[4] ^= 1;
            assert!(parse(&bytes).is_none());
            bytes[4] ^= 1;
            bytes[HEADER + 2] = 0;
            assert!(parse(&bytes).is_none());
            bytes[HEADER + 2] = 3;
            bytes[HEADER + 7..HEADER + 11].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(parse(&bytes).is_none());
        }
        let mut unicode = header(HAS_ICON_LOCATION | IS_UNICODE, 0);
        unicode.extend([1, 0, 0, 0xd8, 0, 0, 0, 0]); // unpaired surrogate
        assert!(parse(&unicode).is_none());
        let mut ansi = header(HAS_ICON_LOCATION, 0);
        ansi.extend([1, 0, 0xff, 0, 0, 0, 0]);
        assert!(parse(&ansi).is_none());
    }

    #[test]
    fn only_fixed_windows_macros_and_absolute_local_icon_libraries_are_replayed() {
        let mut bytes = header(HAS_EXP_ICON, -4);
        let mut block = [0u8; 0x314];
        block[..4].copy_from_slice(&0x314u32.to_le_bytes());
        block[4..8].copy_from_slice(&0xa0000007u32.to_le_bytes());
        let ansi = br"%windir%\system32\shell32.dll";
        block[8..8 + ansi.len()].copy_from_slice(ansi);
        let target = r"%SystemRoot%\system32\shell32.dll";
        for (at, unit) in block[268..].chunks_exact_mut(2).zip(target.encode_utf16()) {
            at.copy_from_slice(&unit.to_le_bytes());
        }
        bytes.extend(block);
        bytes.extend([0; 4]);
        assert_eq!(parse(&bytes), Some((target.into(), -4)));
        assert_eq!(icon_name(target), Some(shell_dll()));
        bytes[HEADER + 268..].fill(0);
        let (name, _) = parse(&bytes).unwrap();
        assert_eq!(icon_name(&name), Some(shell_dll()));
        bytes[HEADER + 4] ^= 1;
        assert!(parse(&bytes).is_none());
        assert_eq!(icon_name("shell32.dll"), Some(shell_dll()));
        for invalid in [
            r"\\server\share\item.ico",
            "//server/share/item.ico",
            r"\\?\C:\icons\item.ico",
            r"\\.\PIPE\item.ico",
            r"\??\C:\icons\item.ico",
            r"%temp%\item.ico",
            r"%windir%\\server\item.ico",
            r"C:\..\item.ico",
            r"C:\icons\.\item.ico",
            r"C:\icons\item:stream.ico",
            r"C:\icons\CON.ico",
            r"C:\icons\lpt3.ico",
            r"C:\.. \item.ico",
            r"C:\icons\NUL .ico",
            r"C:\icons\*.ico",
            r"C:\icons\item.lnk",
            r"C:icons\item.ico",
            "item.ico",
            r"C:\icons\%windir%\file.ico",
            "/outside/file.ico",
        ] {
            assert!(icon_name(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn marked_folders_use_their_profile_icon_for_both_open_and_closed_views() {
        use crate::kernel32::file::{
            SetFileAttributesW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_SYSTEM,
        };
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("folder-icon-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\folder-icon-test", &root);
        for (leaf, profile, expected, group) in [
            (
                "relative",
                "IconFile=\".\\folder.ico\"\r\nIconIndex=0",
                r"Q:\folder-icon-test\relative\folder.ico".to_owned(),
                0,
            ),
            (
                "resource",
                "IconResource=%windir%\\system32\\shell32.dll,-8240",
                shell_dll(),
                -8240,
            ),
            ("traversal", "IconResource=..\\other.ico,0", shell_dll(), -4),
        ] {
            let dir = root.join(leaf);
            fs::create_dir(&dir).unwrap();
            let ini = dir.join("desktop.ini");
            let icon = dir.join("folder.ico");
            let pixel = [172, 43, 31, 255];
            fs::write(&icon, super::super::tests::ico(pixel)).unwrap();
            fs::write(&ini, format!("[.ShellClassInfo]\r\n{profile}\r\n")).unwrap();
            let path = format!(r"Q:\folder-icon-test\{leaf}");
            let guest = to_wide_z(&path);
            unsafe {
                assert!(folder_location(&path).is_none());
                assert_eq!(
                    SetFileAttributesW(guest.as_ptr(), FILE_ATTRIBUTE_SYSTEM),
                    TRUE
                );
                let mut info = [0u8; 696];
                let output = info.as_mut_ptr();
                let query = |flags| {
                    SHGetFileInfoW(guest.as_ptr(), FILE_ATTRIBUTE_DIRECTORY, output, 696, flags)
                };
                assert_eq!(query(SHGFI_ICONLOCATION), 1);
                assert_eq!(crate::strings::from_wide(output.add(16).cast()), expected);
                assert_eq!(output.add(8).cast::<i32>().read_unaligned(), group);
                assert_eq!(query(SHGFI_USEFILEATTRIBUTES | SHGFI_ICONLOCATION), 1);
                assert_eq!(
                    crate::strings::from_wide(output.add(16).cast()),
                    shell_dll()
                );
                assert_eq!(output.add(8).cast::<i32>().read_unaligned(), -4);
                if leaf == "relative" {
                    assert_eq!(query(SHGFI_ICON | SHGFI_SMALLICON | SHGFI_OPENICON), 1);
                    let icon = Icon(output.cast::<usize>().read_unaligned());
                    assert_eq!(cursor::icon_frame(icon.0).unwrap().2[..4], pixel);

                    // Replace the profile pathname without changing the
                    // checked file. A fresh lookup must reject aliases,
                    // while the held descriptor still names the old bytes.
                    let pinned = local_file(&format!(r"{path}\desktop.ini")).unwrap();
                    let saved = dir.join("old.ini");
                    fs::rename(&ini, &saved).unwrap();
                    symlink(&saved, &ini).unwrap();
                    assert!(folder_location(&path).is_none());
                    assert_eq!(
                        folder_profile_location(&path, &pinned),
                        Some((expected.clone(), group))
                    );
                    fs::remove_file(&ini).unwrap();
                    fs::hard_link(&saved, &ini).unwrap();
                    assert!(folder_location(&path).is_none());
                    fs::remove_file(&ini).unwrap();
                    let large = File::create(&ini).unwrap();
                    large.set_len(MAX_LINK as u64 + 1).unwrap();
                    drop(large);
                    assert!(folder_location(&path).is_none());
                    fs::remove_file(&ini).unwrap();
                    fs::rename(&saved, &ini).unwrap();
                }
                let mut raw = null_mut();
                assert_eq!(
                    SHCreateFileExtractIconW(
                        guest.as_ptr(),
                        FILE_ATTRIBUTE_DIRECTORY,
                        &IID_EXTRACT_W,
                        &mut raw
                    ),
                    S_OK
                );
                let ext = ComPtr::from_raw(raw).unwrap();
                let mut file = [0u16; MAX_PATH];
                let mut index = 99;
                let mut flags = 99;
                assert_eq!(
                    extractor_location_w(
                        ext.as_ptr().cast(),
                        GIL_OPENICON,
                        file.as_mut_ptr(),
                        MAX_PATH as u32,
                        &mut index,
                        &mut flags
                    ),
                    S_OK
                );
                if leaf == "traversal" {
                    assert_eq!((index, flags), (-5, 0));
                } else {
                    assert_eq!((index, flags), (group, GIL_PERINSTANCE));
                }
                assert_eq!(crate::strings::from_wide(file.as_ptr()), expected);
                assert_eq!(
                    extractor_location_w(
                        ext.as_ptr().cast(),
                        GIL_DEFAULTICON,
                        file.as_mut_ptr(),
                        MAX_PATH as u32,
                        &mut index,
                        &mut flags
                    ),
                    S_OK
                );
                assert_eq!((index, flags), (-4, 0));
                assert_eq!(
                    SetFileAttributesW(guest.as_ptr(), FILE_ATTRIBUTE_DIRECTORY),
                    TRUE
                );
            }
            fs::remove_file(ini).unwrap();
            fs::remove_file(icon).unwrap();
            fs::remove_dir(dir).unwrap();
        }
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn folder_classes_resolve_only_local_icon_data_and_preserve_signed_resource_ids() {
        use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW};
        use crate::kernel32::file::{
            SetFileAttributesW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_SYSTEM,
        };

        // Register only DefaultIcon in a unique process-local test key.
        // There is no server, handler or class factory for these GUIDs.
        struct Class {
            guid: String,
            root: Vec<u16>,
            value: HANDLE,
        }

        impl Class {
            unsafe fn create(prefix: &str) -> Self {
                let guid = crate::misc::guid_string(crate::misc::new_guid().as_ptr());
                let root = to_wide_z(&format!("{prefix}{guid}"));
                let key = to_wide_z(&format!(r"{prefix}{guid}\DefaultIcon"));
                let mut value = null_mut();
                let mut disposition = 0;
                assert_eq!(
                    RegCreateKeyExW(
                        HKCR as HANDLE,
                        key.as_ptr(),
                        0,
                        null_mut(),
                        0,
                        2,
                        null_mut(),
                        &mut value,
                        &mut disposition,
                    ),
                    0
                );
                assert_eq!(disposition, 1);
                Self { guid, root, value }
            }

            unsafe fn set(&self, path: &str, kind: u32) {
                let bytes = to_wide_z(path);
                assert_eq!(
                    RegSetValueExW(
                        self.value,
                        std::ptr::null(),
                        0,
                        kind,
                        bytes.as_ptr().cast(),
                        (bytes.len() * 2) as u32,
                    ),
                    0
                );
            }
        }

        impl Drop for Class {
            fn drop(&mut self) {
                unsafe {
                    RegCloseKey(self.value);
                    RegDeleteTreeW(HKCR as HANDLE, self.root.as_ptr());
                }
            }
        }

        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("folder-class-icon-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\folder-class-icon", &root);
        let dir = root.join("decorated");
        fs::create_dir(&dir).unwrap();
        let path = r"Q:\folder-class-icon\decorated";
        let guest = to_wide_z(path);
        let ini = dir.join("desktop.ini");
        let icon = root.join("custom,resource.ico");
        let alias = root.join("alias.ico");
        let color = [117, 58, 191, 255];
        fs::write(&icon, super::super::tests::ico(color)).unwrap();
        symlink(&icon, &alias).unwrap();

        unsafe {
            let first = Class::create("");
            let second = Class::create(r"CLSID\");
            let profile = format!(
                "[.ShellClassInfo]\r\nCLSID={}\r\nCLSID2={}\r\n",
                first.guid, second.guid,
            );
            fs::write(&ini, &profile).unwrap();
            first.set(r#""%windir%\system32\shell32.dll",-1"#, 2);
            second.set(r#""Q:\folder-class-icon\custom,resource.ico",0"#, 1);
            assert!(folder_location(path).is_none());
            assert_eq!(
                SetFileAttributesW(guest.as_ptr(), FILE_ATTRIBUTE_SYSTEM),
                TRUE
            );
            assert_eq!(folder_location(path), Some((shell_dll(), -1)));
            let mut info = [0u8; 696];
            let out = info.as_mut_ptr();
            let query = |flags| SHGetFileInfoW(guest.as_ptr(), 0, out, 696, flags);
            assert_eq!(query(SHGFI_ICONLOCATION | SHGFI_OPENICON), 1);
            assert_eq!(out.add(8).cast::<i32>().read_unaligned(), -1);
            assert_eq!(query(SHGFI_ICON | SHGFI_SMALLICON), 1);
            let extracted = Icon(out.cast::<usize>().read_unaligned());
            let (small_w, small_h) = icon_metrics(true);
            let direct = builtin_icon(1, small_w, small_h);
            assert!(cursor::same_icon_data(extracted.0, direct.0));

            for blocked in [
                "%1",
                r"\\server\share\remote.ico,2",
                r"%USERPROFILE%\untrusted.ico,0",
                r"Q:\folder-class-icon\decorated\..\custom.ico,0",
                r"Q:\folder-class-icon\alias.ico,0",
                r"Q:\folder-class-icon\recursive.lnk,0",
                r#""shell32.dll,-1"#,
            ] {
                first.set(blocked, 2);
                assert!(folder_class_location(&first.guid).is_none(), "{blocked}");
            }
            assert!(folder_class_location(&format!(r"{}\Other", first.guid)).is_none());
            assert_eq!(
                folder_location(path),
                Some((r"Q:\folder-class-icon\custom,resource.ico".into(), 0))
            );
            assert_eq!(query(SHGFI_ICON | SHGFI_SMALLICON), 1);
            let extracted = Icon(out.cast::<usize>().read_unaligned());
            assert_eq!(cursor::icon_frame(extracted.0).unwrap().2[..4], color);
            fs::write(&ini, format!("{profile}IconFile=..\\blocked.ico\r\n")).unwrap();
            assert!(folder_location(path).is_none());
            assert_eq!(
                SetFileAttributesW(guest.as_ptr(), FILE_ATTRIBUTE_DIRECTORY),
                TRUE
            );
            for class in [first, second] {
                let guid = class.guid.clone();
                drop(class);
                assert!(folder_class_location(&guid).is_none());
            }
        }
        for file in [ini, alias, icon] {
            fs::remove_file(file).unwrap();
        }
        fs::remove_dir(dir).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn shortcut_icons_read_a_pinned_resource_and_never_follow_guest_aliases() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("shell-icon-link-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\shell-icon-link", &dir);
        let source = dir.join("sample.lnk");
        let icon = dir.join("custom.ico");
        let original = [13, 17, 93, 255];
        let replacement = [102, 148, 35, 255];
        fs::write(&icon, super::super::tests::ico(original)).unwrap();
        let guest_link = r"Q:\shell-icon-link\sample.lnk";
        let guest_icon = r"Q:\shell-icon-link\custom.ico";
        fs::write(&source, sample(guest_icon, 0, true)).unwrap();
        assert_eq!(location(guest_link), Some((guest_icon.into(), 0)));
        let held = Library::open(guest_icon).unwrap();
        let file = to_wide_z(guest_link);
        let path = to_wide_z(guest_icon);
        unsafe {
            let mut info = [0u8; 697];
            let output = info.as_mut_ptr().add(1);
            let query = |flags| SHGetFileInfoW(file.as_ptr(), 0, output, 696, flags);
            assert_eq!(query(SHGFI_ICONLOCATION), 1);
            assert_eq!(crate::strings::from_wide(output.add(16).cast()), guest_icon);
            assert_eq!(output.add(8).cast::<i32>().read_unaligned(), 0);
            assert_eq!(query(SHGFI_ICONLOCATION | SHGFI_USEFILEATTRIBUTES), 1);
            assert_eq!(
                crate::strings::from_wide(output.add(16).cast()),
                shell_dll()
            );
            assert_eq!(query(SHGFI_ICON | SHGFI_SMALLICON | SHGFI_OVERLAYINDEX), 1);
            let index = output.add(8).cast::<i32>().read_unaligned();
            assert_eq!(index >> 24, Overlay::Link.slot());
            let rendered = Icon(output.cast::<usize>().read_unaligned());
            assert_eq!(cursor::icon_only_dimensions(rendered.0), Some((16, 16)));
            let pos = index & 0x00ff_ffff;
            let images = system_images().unwrap();
            let color = |n| {
                let cell = Icon(lists::ImageList_GetIcon(images.handle(1), n, 0));
                cursor::icon_frame(cell.0).unwrap().2[..4].to_vec()
            };
            assert_eq!(color(pos), original);

            let mut extractor = null_mut();
            assert_eq!(
                SHCreateFileExtractIconW(file.as_ptr(), 0, &IID_EXTRACT_W, &mut extractor),
                S_OK
            );
            let extractor = ComPtr::from_raw(extractor).unwrap();
            let mut name = [0u16; MAX_PATH];
            let mut group = -1i32;
            assert_eq!(
                extractor_location_w(
                    extractor.as_ptr().cast(),
                    0,
                    name.as_mut_ptr(),
                    MAX_PATH as u32,
                    &mut group,
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(crate::strings::from_wide(name.as_ptr()), guest_icon);
            assert_eq!(group, 0);
            let mut big = Icon::default();
            let mut small = Icon::default();
            assert_eq!(
                extractor_extract_w(
                    extractor.as_ptr().cast(),
                    name.as_ptr(),
                    0,
                    &mut big.0,
                    &mut small.0,
                    (13 << 16) | 23
                ),
                S_OK
            );
            assert_eq!(cursor::icon_only_dimensions(big.0), Some((23, 23)));
            assert_eq!(cursor::icon_only_dimensions(small.0), Some((13, 13)));

            // A rename cannot redirect an existing descriptor. A later
            // request reads the new file, and a symlink cannot replace it.
            let saved = dir.join("saved.ico");
            fs::rename(&icon, &saved).unwrap();
            fs::write(&icon, super::super::tests::ico(replacement)).unwrap();
            let pinned = held.icon(0, 16, 16).unwrap();
            assert_eq!(cursor::icon_frame(pinned.0).unwrap().2[..4], original);
            SHUpdateImageW(path.as_ptr(), 0, 0, pos);
            assert_eq!(color(pos), replacement);
            fs::remove_file(&icon).unwrap();
            symlink(&saved, &icon).unwrap();
            assert!(location(guest_link).is_none());
            assert!(Library::open(guest_icon).is_none());
            let mut bad = usize::MAX;
            assert_eq!(
                extractor_extract_w(
                    extractor.as_ptr().cast(),
                    name.as_ptr(),
                    0,
                    &mut bad,
                    null_mut(),
                    0
                ),
                E_FAIL
            );
            assert_eq!(bad, usize::MAX);
            SHUpdateImageW(path.as_ptr(), 0, 0, pos);
            assert_eq!(color(pos), replacement);
            fs::remove_file(&icon).unwrap();
            let alias = dir.join("alias");
            symlink(&dir, &alias).unwrap();
            assert!(Library::open(r"Q:\shell-icon-link\alias\saved.ico").is_none());
            fs::remove_file(alias).unwrap();
            fs::remove_file(saved).unwrap();
        }
        fs::remove_file(source).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
