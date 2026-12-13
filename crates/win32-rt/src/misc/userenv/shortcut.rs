//! USERENV ordinal 138. ABI and parameters from Wine 12.0-rc2
//! dlls/userenv/userenv_main.c (Mike McCormack for CodeWeavers,
//! Lei Zhang for Google, LGPL-2.1-or-later). Wine has no writer here.
//! Binary layout follows MS-SHLLINK sections 2.1, 2.4 and 2.5.
//! This writes a relative link inside a mounted guest folder. It never
//! executes the target, modifies an existing file or activates the shell.

use super::*;
use crate::misc::shell32;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

unsafe fn text(ptr: LPCSTR) -> Result<String, u32> {
    if ptr.is_null() {
        return Ok(String::new());
    }
    let bytes = memory::read_terminated_bytes::<1>(ptr as usize, 4 * 260)?;
    let units = crate::kernel32::string::mb_to_wide(0, 8, &bytes)?;
    if units.len() >= 260 {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    String::from_utf16(&units).map_err(|_| ERROR_NO_UNICODE_TRANSLATION)
}

fn component(s: &str) -> bool {
    !s.is_empty()
        && !s.ends_with(['.', ' '])
        && !s.contains(['\\', '/', ':', '"', '<', '>', '|', '?', '*', '%'])
        && !s.chars().any(char::is_control)
        && !s.eq_ignore_ascii_case("Startup")
}

fn absolute(s: &str) -> bool {
    matches!(s.as_bytes(), [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic())
        && s[3..].split('\\').all(component)
}

fn relative(folder: &str, target: &str) -> Result<String, u32> {
    if !absolute(folder) || !absolute(target) {
        return Err(ERROR_INVALID_NAME);
    }
    let source: Vec<_> = folder.split('\\').collect();
    let dest: Vec<_> = target.split('\\').collect();
    let n = source
        .iter()
        .zip(&dest)
        .take_while(|(a, b)| a.eq_ignore_ascii_case(b))
        .count();
    if n == 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let mut parts = vec![".."; source.len() - n];
    if parts.is_empty() {
        parts.push(".");
    }
    parts.extend_from_slice(&dest[n..]);
    Ok(parts.join("\\"))
}

struct Shortcut {
    name: String,
    target: String,
    icon: String,
    index: u32,
    work: String,
    hotkey: u16,
    show: u32,
    comment: String,
}

impl Shortcut {
    fn encode(&self, folder: &str) -> Result<Vec<u8>, u32> {
        if !component(&self.name)
            || (!self.icon.is_empty() && !absolute(&self.icon))
            || (!self.work.is_empty() && !absolute(&self.work))
        {
            return Err(ERROR_INVALID_NAME);
        }
        let path = relative(folder, &self.target)?;
        let mut data = vec![0u8; 76];
        data[0] = 76;
        data[4..20].copy_from_slice(&[1, 20, 2, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
        data[20] = 0x80; // IsUnicode
        data[56..60].copy_from_slice(&self.index.to_le_bytes());
        let show = match self.show {
            3 | 7 => self.show,
            _ => 1,
        };
        data[60..64].copy_from_slice(&show.to_le_bytes());
        data[64..66].copy_from_slice(&self.hotkey.to_le_bytes());
        for (flag, value) in [
            (4, &self.comment),
            (8, &path),
            (16, &self.work),
            (64, &self.icon),
        ] {
            if value.is_empty() {
                continue;
            }
            let n = value.encode_utf16().count();
            if n >= 260 {
                return Err(ERROR_INSUFFICIENT_BUFFER);
            }
            data[20] |= flag;
            data.extend((n as u16).to_le_bytes());
            data.extend(value.encode_utf16().flat_map(u16::to_le_bytes));
        }
        data.extend(0u32.to_le_bytes()); // ExtraData terminal block
        Ok(data)
    }

    fn save(&self, folder: &str) -> Result<(), u32> {
        let data = self.encode(folder)?;
        let guest = format!(r"{folder}\{}.lnk", self.name);
        if guest.encode_utf16().count() >= 260 {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        let parent = shell32::checked_host(folder, false)?;
        let host = shell32::checked_host(&guest, true)?;
        if host.parent() != Some(parent.as_path()) {
            return Err(ERROR_ACCESS_DENIED);
        }
        // Canonicalize the VFS anchor alone. Reject component symlinks at
        // open, including swaps after checked_host inspected the parent.
        let (_, mount) = crate::path::list_mounts()
            .into_iter()
            .find(|(prefix, _)| {
                guest
                    .get(..prefix.len())
                    .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
                    && guest.as_bytes().get(prefix.len()) == Some(&b'\\')
            })
            .ok_or(ERROR_ACCESS_DENIED)?;
        let suffix = host.strip_prefix(&mount).map_err(|_| ERROR_ACCESS_DENIED)?;
        let anchored = mount.canonicalize().map_err(io_error)?.join(suffix);
        let mut file = std::fs::OpenOptions::new()
            .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
            .write(true)
            .create_new(true)
            .open(anchored)
            .map_err(io_error)?;
        file.write_all(&data).map_err(io_error)
    }
}

fn io_error(error: std::io::Error) -> u32 {
    crate::types::errno_to_win32(error.raw_os_error().unwrap_or(libc::EIO))
}

pub(super) unsafe extern "win64" fn create(
    csidl: i32,
    directory: LPCSTR,
    name: LPCSTR,
    target: LPCSTR,
    icon: LPCSTR,
    index: u32,
    work: LPCSTR,
    hotkey: u16,
    show: u32,
    comment: LPCSTR,
    localized: LPCSTR,
    resource: u32,
) -> BOOL {
    let perform = || -> Result<(), u32> {
        if name.is_null() || target.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if !matches!(csidl, 0 | 2 | 5 | 6 | 0x0b | 0x10 | 0x16 | 0x17 | 0x19)
            || resource != 0
            || !text(localized)?.is_empty()
        {
            return Err(ERROR_NOT_SUPPORTED);
        }
        let sub = text(directory)?.replace('/', "\\");
        if !sub.is_empty() && !sub.split('\\').all(component) {
            return Err(ERROR_INVALID_NAME);
        }
        let link = Shortcut {
            name: text(name)?,
            target: text(target)?.replace('/', "\\"),
            icon: text(icon)?.replace('/', "\\"),
            index,
            work: text(work)?.replace('/', "\\"),
            hotkey,
            show,
            comment: text(comment)?,
        };
        let mut folder = [0u16; 260];
        // No CREATE flag. Existing guest folders only.
        let hr = shell32::SHGetFolderPathAndSubDirW(
            null_mut(),
            csidl,
            null_mut(),
            0,
            strings::to_wide_z(&sub).as_ptr(),
            folder.as_mut_ptr(),
        );
        if hr < 0 {
            return Err(hr as u32 & 0xffff);
        }
        link.save(&strings::from_wide(folder.as_ptr()))
    };
    match perform() {
        Ok(()) => TRUE,
        Err(error) => fail(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_names_and_counted_unicode_data_roundtrip_without_activation() {
        let link = Shortcut {
            name: "Manual".into(),
            target: r"Q:\Books\Résumé.txt".into(),
            icon: r"Q:\Books\Icon.ico".into(),
            index: 0xffff_fffe,
            work: r"Q:\Books".into(),
            hotkey: 0x341,
            show: 3,
            comment: "Help 📚".into(),
        };
        let bytes = link.encode(r"Q:\Docs").unwrap();
        assert_eq!(bytes[20], 0xdc);
        assert_eq!(&bytes[56..60], &0xffff_fffeu32.to_le_bytes());
        assert_eq!(bytes[60], 3);
        assert_eq!(&bytes[64..66], &0x341u16.to_le_bytes());
        let mut offset = 76;
        for expected in [
            "Help 📚",
            r"..\Books\Résumé.txt",
            r"Q:\Books",
            r"Q:\Books\Icon.ico",
        ] {
            let count = u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap()) as usize;
            offset += 2;
            assert_eq!(count, expected.encode_utf16().count());
            let end = offset + count * 2;
            let field: Vec<_> = bytes[offset..end]
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect();
            assert_eq!(String::from_utf16(&field).unwrap(), expected);
            offset = end;
        }
        assert_eq!(&bytes[offset..], &[0; 4]);
        assert_eq!(link.encode(r"R:\Docs"), Err(ERROR_NOT_SUPPORTED));
        assert_eq!(link.encode(r"Q:\..\Docs"), Err(ERROR_INVALID_NAME));
        let temp = std::env::temp_dir().join(format!("profile-link-{}", std::process::id()));
        std::fs::create_dir(&temp).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\Docs", &temp);
        let dest = temp.join("Manual.lnk");
        link.save(r"Q:\Docs").unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), bytes);
        assert_eq!(link.save(r"Q:\Docs"), Err(ERROR_ALREADY_EXISTS));
        assert_eq!(std::fs::read(&dest).unwrap(), bytes);
        std::fs::remove_file(dest).unwrap();
        std::fs::remove_dir(temp).unwrap();
    }

    #[test]
    fn bad_inputs_are_rejected_before_folder_lookup() {
        let ptr = std::ptr::null();
        let target = b"Q:\\Manual.txt\0".as_ptr();
        unsafe {
            assert_eq!(
                create(5, ptr, ptr, target, ptr, 0, ptr, 0, 0, ptr, ptr, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            let name = b"Manual\0".as_ptr();
            assert_eq!(
                create(
                    5,
                    b"..\0".as_ptr(),
                    name,
                    target,
                    ptr,
                    0,
                    ptr,
                    0,
                    0,
                    ptr,
                    ptr,
                    0
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_NAME);
            assert_eq!(
                create(5, ptr, name, target, ptr, 0, ptr, 0, 0, ptr, ptr, 5),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_NOT_SUPPORTED);
        }
    }
}
