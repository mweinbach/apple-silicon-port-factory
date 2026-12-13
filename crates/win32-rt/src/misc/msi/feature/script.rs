//! Read the product identity in a Windows Installer application advertise
//! script. Based on Microsoft Open Specifications [MS-GPSI] sections 2.2.4,
//! 2.2.4.1 and 2.2.4.2. Wine 12.0-rc2 dlls/msi/msi.spec reserves 68 and 69.
//! No record is executed. Embedded source locations are never opened.
use super::*;

const SIGNATURE: u32 = 1_397_708_873;
// Even a 255-argument record of maximum-size short UTF-16 strings takes
// under 8 MiB. Bound extended records separately from MSI database images.
const MAX_SCRIPT: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
enum Arg<'a> {
    Null,
    Integer(u32),
    Ascii(&'a str),
    Wide(&'a [u8]),
}

use Arg::{Ascii, Integer, Null, Wide};

fn decode(bytes: &[u8]) -> impl Iterator<Item = Result<char, std::char::DecodeUtf16Error>> + '_ {
    char::decode_utf16(
        bytes
            .chunks_exact(2)
            .map(|n| u16::from_le_bytes([n[0], n[1]])),
    )
}

impl Arg<'_> {
    fn text(self) -> Option<String> {
        match self {
            Ascii(value) => Some(value.to_owned()),
            Wide(bytes) => decode(bytes).collect::<Result<String, _>>().ok(),
            _ => None,
        }
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (data, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(data)
    }

    fn dword(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn argument(&mut self) -> Option<Arg<'a>> {
        let word = u16::from_le_bytes(self.take(2)?.try_into().ok()?);
        let (kind, length) = match word {
            0 | 0x8000 => return Some(Null),
            0x4000 => return Some(Integer(self.dword()?)),
            0xc000 => {
                let tag = self.dword()?;
                let length = tag & 0x3fff_ffff;
                if length <= 0x3fff {
                    return None;
                }
                (tag >> 30, length as usize)
            }
            _ => (u32::from(word >> 14), (word & 0x3fff) as usize),
        };
        match kind {
            0 => {
                let bytes = &self.take(length.next_multiple_of(2))?[..length];
                if !bytes.is_ascii() || bytes.contains(&0) {
                    return None;
                }
                Some(Ascii(std::str::from_utf8(bytes).ok()?))
            }
            3 => {
                let bytes = self.take(length.checked_mul(2)?)?;
                decode(bytes)
                    .all(|c| c.is_ok_and(|c| c != '\0'))
                    .then_some(Wide(bytes))
            }
            // None of the product advertisement fields is a binary stream.
            _ => None,
        }
    }

    fn record(&mut self, opcode: u8) -> Option<Vec<Arg<'a>>> {
        let header = self.take(2)?;
        if header[0] != opcode {
            return None;
        }
        (0..header[1]).map(|_| self.argument()).collect()
    }

    fn header(&mut self) -> Option<u32> {
        let args = self.record(2)?;
        let (stamp, script) = args.split_at_checked(4)?;
        let [Integer(SIGNATURE), Integer(_), Integer(date), Integer(language)] = stamp else {
            return None;
        };
        let [Integer(platform), Integer(3), Integer(major), Integer(minor), Integer(0)] = script
        else {
            return None;
        };
        if !matches!(*platform, 0 | 0x60000 | 0x90000) {
            return None;
        }
        if (*major, *minor) != (21, 4) {
            log::warn!("MsiGetProductInfoFromScript: unsupported script version {major}.{minor}");
            return None;
        }
        drive::dos_timestamp(*date)?;
        Some(*language)
    }

    fn publish(&mut self, code: &str) -> Option<()> {
        match self.record(16)?.as_slice() {
            [Ascii(package)] if package.eq_ignore_ascii_case(code) => Some(()),
            _ => None,
        }
    }

    fn sources(&mut self) -> Option<()> {
        let args = self.record(9)?;
        let [Null, Null, prompt, package, Integer(count), media @ .., launch] = args.as_slice()
        else {
            return None;
        };
        if matches!(prompt, Integer(_))
            || matches!(package, Integer(_))
            || !matches!(launch, Ascii(_) | Wide(_))
            || media.len() != (*count as usize).checked_mul(3)?
        {
            return None;
        }
        for disk in media.chunks_exact(3) {
            if !matches!(disk[0], Integer(1..=0x7fff))
                || matches!(disk[1], Integer(_))
                || matches!(disk[2], Integer(_))
            {
                return None;
            }
        }
        Some(())
    }
}

struct Info {
    product: String,
    name: String,
    package: String,
    version: u32,
    language: u16,
}

fn parse(bytes: &[u8]) -> Option<Info> {
    let mut reader = Reader(bytes);
    let language = reader.header()?;
    let args = reader.record(4)?;
    let (identity, rest) = args.split_at_checked(5)?;
    let [Ascii(product), name, package, Integer(lcid), Integer(version)] = identity else {
        return None;
    };
    let (source, flags) = rest.split_at_checked(5)?;
    let [Integer(0 | 1), Integer(0), Null | Ascii(_), media, Ascii(package_code)] = source else {
        return None;
    };
    let [Null, Null, Integer(0 | 1), Integer(0 | 1), Integer(0), Integer(0..=6)] = flags else {
        return None;
    };
    if language != *lcid
        || !is_valid_guid_braced(product)
        || product.bytes().any(|ch| ch.is_ascii_lowercase())
        || !is_valid_guid_braced(package_code)
        || matches!(media, Integer(_))
    {
        return None;
    }
    // The grammar and the published example put ProductPublish first.
    // The opcode table also specifies the reverse order. Require each once.
    if reader.0.first() == Some(&16) {
        reader.publish(package_code)?;
        reader.sources()?;
    } else {
        reader.sources()?;
        reader.publish(package_code)?;
    }
    if !matches!(
        reader.record(3)?.as_slice(),
        [Integer(0), Integer(0), Integer(0)]
    ) || !reader.0.is_empty()
    {
        return None;
    }
    Some(Info {
        product: (*product).into(),
        name: name.text()?,
        package: package.text()?,
        version: *version,
        language: language as u16,
    })
}

fn load(path: &str) -> Option<Info> {
    use std::io::Read;
    drive_letter(path)?;
    if path.contains('%') || !path[3..].split(['\\', '/']).all(valid_leaf) {
        return None;
    }
    let host = Drives(crate::path::list_mounts()).existing(path)?;
    let file = drive::open(path, &host)?;
    let size = file.metadata().ok()?.len();
    if size > MAX_SCRIPT {
        log::warn!("MsiGetProductInfoFromScript: script exceeds 16 MiB");
        return None;
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size as usize).ok()?;
    if file.take(size + 1).read_to_end(&mut bytes).ok()? as u64 != size {
        return None;
    }
    parse(&bytes)
}

/// The SDK marks every output optional. A supplied variable-size buffer
/// requires its own character count. A size-only query can omit that buffer.
pub(super) unsafe fn get<T>(
    path: &str,
    product: *mut T,
    language: *mut u16,
    version: *mut u32,
    name: *mut T,
    name_len: *mut u32,
    package: *mut T,
    package_len: *mut u32,
    write: unsafe fn(&str, *mut T, *mut u32) -> u32,
) -> u32 {
    if path.is_empty()
        || !name.is_null() && name_len.is_null()
        || !package.is_null() && package_len.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(info) = load(path) else {
        return ERROR_INSTALL_FAILURE;
    };
    if !product.is_null() {
        write(&info.product, product, &mut 39);
    }
    if !language.is_null() {
        language.write_unaligned(info.language);
    }
    if !version.is_null() {
        version.write_unaligned(info.version);
    }
    let first = write(&info.name, name, name_len);
    let second = write(&info.package, package, package_len);
    if first != ERROR_SUCCESS {
        first
    } else {
        second
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Root;
    use super::*;
    use std::fs;

    const PRODUCT: &str = "{C62A3D47-177E-4DA1-B4AD-A9CF88CB34D5}";
    const CODE: &str = "{9E41372B-CF51-4050-A431-C55FD644BB7D}";
    const TITLE: &str = "Client \u{0394}\u{1f680}";
    const FILE: &str = "setup.msi";
    const LANG: u16 = 1041;
    const VERSION: u32 = 0xf21c_0f04;
    const GUEST: &str = r"Y:\data.aas";

    fn int(value: u32) -> Vec<u8> {
        let mut bytes = vec![0, 0x40];
        bytes.extend(value.to_le_bytes());
        bytes
    }

    fn ascii(value: &str) -> Vec<u8> {
        assert!(value.is_ascii() && value.len() <= 0x3fff);
        let mut bytes = (value.len() as u16).to_le_bytes().to_vec();
        bytes.extend(value.as_bytes());
        if value.len() % 2 == 1 {
            bytes.push(0);
        }
        bytes
    }

    fn wide(value: &str) -> Vec<u8> {
        let n = value.encode_utf16().count();
        let mut bytes = if n > 0x3fff {
            let mut prefix = vec![0, 0xc0];
            prefix.extend((0xc000_0000 | n as u32).to_le_bytes());
            prefix
        } else {
            (0xc000 | n as u16).to_le_bytes().to_vec()
        };
        bytes.extend(value.encode_utf16().flat_map(u16::to_le_bytes));
        bytes
    }

    type Record = (u8, Vec<Vec<u8>>);

    fn records() -> [Record; 5] {
        let null = || vec![0, 0x80];
        let date = (45 << 25) | (6 << 21) | (16 << 16) | (12 << 11);
        [
            (
                2,
                [SIGNATURE, 400, date, LANG.into(), 9 << 16, 3, 21, 4, 0]
                    .into_iter()
                    .map(int)
                    .collect(),
            ),
            (
                4,
                vec![
                    ascii(PRODUCT),
                    wide(TITLE),
                    ascii(FILE),
                    int(LANG.into()),
                    int(VERSION),
                    int(1),
                    int(0),
                    ascii(""),
                    null(),
                    ascii(CODE),
                    null(),
                    null(),
                    int(0),
                    int(1),
                    int(0),
                    int(2),
                ],
            ),
            (16, vec![ascii(CODE)]),
            // The embedded location is metadata, never a path to access.
            (
                9,
                vec![
                    null(),
                    null(),
                    null(),
                    ascii(""),
                    int(1),
                    int(1),
                    wide("Volume"),
                    null(),
                    ascii(r"\\offline.invalid\media\"),
                ],
            ),
            (3, vec![int(0), int(0), int(0)]),
        ]
    }

    fn encode(records: &[Record]) -> Vec<u8> {
        let mut data = Vec::new();
        for (opcode, args) in records {
            data.extend([*opcode, args.len() as u8]);
            for arg in args {
                data.extend(arg);
            }
        }
        data
    }

    #[test]
    fn validates_the_complete_advertisement_before_returning_identity() {
        let mut records = records();
        let bytes = encode(&records);
        let product = parse(&bytes).unwrap();
        assert_eq!(product.product, PRODUCT);
        assert_eq!(product.name, TITLE);
        assert_eq!(product.package, FILE);
        assert_eq!(product.language, LANG);
        assert_eq!(product.version, VERSION);
        for n in 0..bytes.len() {
            assert!(parse(&bytes[..n]).is_none(), "truncated at {n}");
        }
        let mut trailing = bytes;
        trailing.extend([4, 16]);
        assert!(parse(&trailing).is_none());
        for (i, j, bad) in [
            (0, 0, int(0)),
            (0, 2, int(0)),
            (0, 2, int((21 << 25) | (2 << 21) | (29 << 16))), // 2001-02-29
            (0, 6, int(22)),
            (1, 0, ascii(&PRODUCT.to_lowercase())),
            (1, 1, wide("\0")),
            (1, 1, vec![1, 0xc0, 0x00, 0xd8]),
            (1, 1, vec![0, 0xc0, 0xff, 0xff, 0xff, 0xff]),
            (1, 2, vec![1, 0x80, 0x41, 0]),
            (1, 3, int(0)),
            (1, 6, int(1)),
            (1, 15, int(7)),
            (2, 0, ascii(PRODUCT)),
            (3, 4, int(u32::MAX)),
            (4, 0, int(1)),
        ] {
            let old = std::mem::replace(&mut records[i].1[j], bad);
            assert!(parse(&encode(&records)).is_none(), "record {i} field {j}");
            records[i].1[j] = old;
        }
        records.swap(2, 3);
        let long = "\u{3042}".repeat(0x4000);
        records[1].1[1] = wide(&long);
        assert_eq!(parse(&encode(&records)).unwrap().name, long);
    }

    #[test]
    fn script_outputs_support_odd_pointers_and_independent_sizes() {
        let root = Root::new();
        let _mount = crate::path::tests::scoped_mount_for_test("Y:", &root.0);
        fs::write(root.0.join("data.aas"), encode(&records())).unwrap();
        let path = to_wide_z(GUEST);
        let mut raw = [0xcdu8; 163];
        unsafe {
            let product = raw.as_mut_ptr().add(1).cast::<u16>();
            let language = raw.as_mut_ptr().add(81).cast::<u16>();
            let version = raw.as_mut_ptr().add(85).cast::<u32>();
            let name = raw.as_mut_ptr().add(91).cast::<u16>();
            let package = raw.as_mut_ptr().add(117).cast::<u16>();
            let n = raw.as_mut_ptr().add(143).cast::<u32>();
            let p = raw.as_mut_ptr().add(151).cast::<u32>();
            let call = || {
                MsiGetProductInfoFromScriptW(
                    path.as_ptr(),
                    product,
                    language,
                    version,
                    name,
                    n,
                    package,
                    p,
                )
            };
            n.write_unaligned(TITLE.encode_utf16().count() as u32);
            p.write_unaligned(10);
            assert_eq!(call(), ERROR_MORE_DATA);
            assert_eq!(read_wide_z(product, 39), PRODUCT);
            assert_eq!(language.read_unaligned(), LANG);
            assert_eq!(version.read_unaligned(), VERSION);
            assert_eq!(read_wide_z(package, 10), FILE);
            assert_eq!(p.read_unaligned(), FILE.len() as u32);
            assert_eq!(n.read_unaligned(), TITLE.encode_utf16().count() as u32);
            n.write_unaligned(n.read_unaligned() + 1);
            p.write_unaligned(3);
            assert_eq!(call(), ERROR_MORE_DATA);
            assert_eq!(read_wide_z(name, 12), TITLE);
            assert_eq!(read_wide_z(package, 3), "se");
            p.write_unaligned(10);
            n.write_unaligned(12);
            assert_eq!(call(), ERROR_SUCCESS);
            for i in [0, 79, 80, 83, 84, 89, 90, 113, 116, 137, 142, 147, 150, 155] {
                assert_eq!(raw[i], 0xcd, "byte {i}");
            }

            let path = b"Y:\\data.aas\0";
            assert_eq!(
                MsiGetProductInfoFromScriptA(
                    path.as_ptr(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    n,
                    null_mut(),
                    p
                ),
                ERROR_SUCCESS
            );
            assert_eq!(n.read_unaligned(), TITLE.len() as u32);
            assert_eq!(p.read_unaligned(), FILE.len() as u32);
            n.write_unaligned(n.read_unaligned() + 1);
            p.write_unaligned(p.read_unaligned() + 1);
            assert_eq!(
                MsiGetProductInfoFromScriptA(
                    path.as_ptr(),
                    product.cast(),
                    null_mut(),
                    null_mut(),
                    name.cast(),
                    n,
                    package.cast(),
                    p
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(product.cast(), 39), PRODUCT);
            assert_eq!(read_ansi_z(name.cast(), TITLE.len() + 1), TITLE);
            assert_eq!(read_ansi_z(package.cast(), 10), FILE);
            assert_eq!(
                MsiGetProductInfoFromScriptA(
                    path.as_ptr(),
                    product.cast(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    package.cast(),
                    null_mut()
                ),
                ERROR_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn invalid_scripts_and_unmapped_sources_leave_outputs_unchanged() {
        let root = Root::new();
        let _mount = crate::path::tests::scoped_mount_for_test("Y:", &root.0);
        let file = root.0.join("data.aas");
        let query = |path: LPCWSTR| unsafe {
            let mut code = [0xcdu16; 39];
            let mut len = 999;
            let rc = MsiGetProductInfoFromScriptW(
                path,
                code.as_mut_ptr(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut len,
                null_mut(),
                null_mut(),
            );
            assert_eq!(len, 999);
            assert_eq!(code, [0xcd; 39]);
            rc
        };
        assert_eq!(query(null()), ERROR_INVALID_PARAMETER);
        assert_eq!(query(to_wide_z("").as_ptr()), ERROR_INVALID_PARAMETER);
        let data = encode(&records());
        fs::write(&file, data).unwrap();
        std::os::unix::fs::symlink(&file, root.0.join("link.aas")).unwrap();
        for path in [
            r"Y:\link.aas",
            r"Y:\..\data.aas",
            r"Y:\missing.aas",
            r"\\?\Y:\data.aas",
            r"\\offline.invalid\media\data.aas",
            "data.aas",
        ] {
            assert_eq!(query(to_wide_z(path).as_ptr()), ERROR_INSTALL_FAILURE);
        }
        fs::write(&file, b"bad").unwrap();
        assert_eq!(query(to_wide_z(GUEST).as_ptr()), ERROR_INSTALL_FAILURE);
        fs::File::create(file)
            .unwrap()
            .set_len(MAX_SCRIPT + 1)
            .unwrap();
        assert_eq!(query(to_wide_z(GUEST).as_ptr()), ERROR_INSTALL_FAILURE);
    }
}
