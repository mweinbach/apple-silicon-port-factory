//! Mount-scoped target and AppSearch paths, plus bounded queries of
//! VS_VERSIONINFO through the runtime's version.dll implementation.
use super::*;
use std::fs::File;
use std::io::ErrorKind;
use std::os::unix::fs::FileExt;
use std::path::Path;

pub(super) fn drive_letter(path: &str) -> Option<u8> {
    match path.as_bytes() {
        [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic() => {
            Some(letter.to_ascii_uppercase())
        }
        _ => None,
    }
}

/// A directory search must never walk the host root exposed by the drive
/// bridge or follow links outside the selected guest mount. Keep the Windows
/// name for all returned properties, including when a path was case-folded.
pub(super) struct Drives(pub(super) Vec<(String, PathBuf)>);

impl Drives {
    pub(super) fn existing(&self, name: &str) -> Option<PathBuf> {
        self.lookup(name).ok().flatten()
    }

    pub(super) fn lookup(&self, name: &str) -> Result<Option<PathBuf>, u32> {
        drive_letter(name).ok_or(ERROR_FUNCTION_FAILED)?;
        let full = crate::path::normalize(name);
        let Some((prefix, root)) = self.0.iter().find(|(prefix, _)| {
            full.get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
                && matches!(full.as_bytes().get(prefix.len()), None | Some(b'\\'))
        }) else {
            return Ok(None);
        };
        let mut host = match root.canonicalize() {
            Ok(root) => root,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(ERROR_FUNCTION_FAILED),
        };
        if host.parent().is_none() || crate::path::is_host_private_keystore_path(&host) {
            return Err(ERROR_FUNCTION_FAILED);
        }
        for part in full[prefix.len()..].split('\\').filter(|s| !s.is_empty()) {
            if !valid_leaf(part) {
                return Err(ERROR_FUNCTION_FAILED);
            }
            let exact = host.join(part);
            let (next, kind) = match exact.symlink_metadata() {
                Ok(meta) => (exact, meta.file_type()),
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    let Some(matching) = std::fs::read_dir(&host)
                        .map_err(|_| ERROR_FUNCTION_FAILED)?
                        .flatten()
                        .find(|entry| {
                            entry
                                .file_name()
                                .to_str()
                                .is_some_and(|text| text.eq_ignore_ascii_case(part))
                        })
                    else {
                        return Ok(None);
                    };
                    (
                        matching.path(),
                        matching.file_type().map_err(|_| ERROR_FUNCTION_FAILED)?,
                    )
                }
                Err(_) => return Err(ERROR_FUNCTION_FAILED),
            };
            if (!kind.is_file() && !kind.is_dir())
                || crate::path::is_host_private_keystore_path(&next)
            {
                return Err(ERROR_FUNCTION_FAILED);
            }
            host = next;
        }
        Ok(Some(host))
    }
}

/// Before calling an API that performs its own VFS lookup, check that it
/// will read the already validated file. In particular, '%' can be expanded
/// by path::absolute while directory enumeration treats it literally.
pub(super) fn maps_to(guest: &str, host: &Path) -> bool {
    !guest.contains('%')
        && crate::path::to_host(guest)
            .and_then(|p| p.canonicalize().ok())
            .is_some_and(|path| path == host)
}

/// DOS date in the high word and time in the low word, as used by
/// Signature.MinDate/MaxDate and advertisement script headers.
pub(super) fn dos_timestamp(n: u32) -> Option<u64> {
    let mut ft = FILETIME::default();
    let valid = unsafe {
        crate::kernel32::time::DosDateTimeToFileTime((n >> 16) as u16, n as u16, &mut ft)
    };
    (valid != FALSE).then(|| ft.to_u64())
}

pub(super) fn version_tuple(version: &str) -> Option<[u16; 4]> {
    let mut fields = [0; 4];
    for (i, part) in version.split('.').enumerate() {
        *fields.get_mut(i)? = part.parse().ok()?;
    }
    Some(fields)
}

pub(super) struct FileVersion {
    pub(super) numbers: [u16; 4],
    pub(super) languages: Vec<u16>,
}

fn query<'a>(data: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let (offset, length, is_text) = crate::misc::version::query_ver_node(data, key)?;
    if is_text {
        return None;
    }
    data.get(offset..)?.get(..length)
}

fn decode_version(fixed: &[u8], translations: &[u8]) -> Option<FileVersion> {
    // VS_FIXEDFILEINFO contains thirteen DWORDs. Its signature and two
    // version fields alone are insufficient evidence of a complete value.
    let fixed = fixed.get(..13 * 4)?;
    let word = |at: usize| u16::from_le_bytes([fixed[at], fixed[at + 1]]);
    if fixed[..4] != 0xfeef_04bdu32.to_le_bytes() || !translations.len().is_multiple_of(4) {
        return None;
    }
    Some(FileVersion {
        numbers: [word(10), word(8), word(14), word(12)],
        languages: translations
            .chunks_exact(4)
            .map(|item| u16::from_le_bytes([item[0], item[1]]))
            .collect(),
    })
}

pub(super) fn read(file: &File, offset: u64, dst: &mut [u8]) -> Result<(), u32> {
    file.read_exact_at(dst, offset).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            ERROR_FILE_INVALID
        } else {
            ERROR_FILE_NOT_FOUND
        }
    })
}

pub(super) fn version(file: &std::fs::File) -> Result<FileVersion, u32> {
    let mut signature = [0; 4];
    read(file, 0, &mut signature)?;
    if signature == *b"OTTO" || signature == [0, 1, 0, 0] {
        return font::version(file);
    }
    if &signature[..2] != b"MZ" {
        return Err(ERROR_FILE_INVALID);
    }
    // Match version.dll's preferred resource order. The language exposed
    // by MSI still comes from the selected block's own translation table.
    let data = crate::misc::version::version_resource(file, &[0x0409, 0])?;
    let fixed = query(&data, r"\");
    let translations = query(&data, r"\VarFileInfo\Translation").unwrap_or_default();
    decode_version(fixed.ok_or(ERROR_FILE_INVALID)?, translations).ok_or(ERROR_FILE_INVALID)
}

pub(super) fn open(guest: &str, host: &Path) -> Option<std::fs::File> {
    if !maps_to(guest, host) {
        return None;
    }
    storage::Location::open(guest, false)?.read_file()
}

pub(super) fn existing_version(guest: &str, host: &Path) -> Option<FileVersion> {
    version(&open(guest, host)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_block_offsets_and_language_pairs_are_checked() {
        let mut fixed = [0; 52];
        fixed[..16].copy_from_slice(&[
            0xbd, 0x04, 0xef, 0xfe, 0, 0, 1, 0, 0, 0, 2, 0, 0x9f, 4, 0x28, 0x0a,
        ]);
        let translations = [0x09, 0x04, 0xb0, 4, 0x0c, 0x04, 0xb0, 4];
        let version = decode_version(&fixed, &translations).unwrap();
        assert_eq!(version.numbers, version_tuple("2.0.2600.1183").unwrap());
        assert_eq!(version.languages, [1033, 1036]);
        assert_eq!(version_tuple("1.2.3.4.5"), None);
        assert_eq!(version_tuple("65536.1"), None);
        assert!(decode_version(&fixed[..15], &[]).is_none());
        assert!(decode_version(&fixed[..51], &[]).is_none());
        assert!(decode_version(&[0; 52], &[]).is_none());
        assert!(decode_version(&fixed, &translations[..3]).is_none());
        assert!(query(&[255, 255, 0, 0, 0, 0], r"\").is_none());
        assert!(query(&[3, 0, 0, 0, 0, 0], r"\").is_none());
    }
}
