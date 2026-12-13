//! AppModel identity conversion for the unpackaged desktop runtime.
//!
//! Adapted from Wine 12.0-rc2 dlls/kernelbase/version.c, include/appmodel.h,
//! and dlls/kernel32/tests/version.c. Copyright 1996-1997 Marcus Meissner,
//! 1997 David Cuthbert, 1999 Ulrich Weigand, 2005 Paul Vriens, 2006 Robert
//! Shearman, 2017 Alistair Leslie-Hughes and the Wine project authors.
//! LGPL-2.1-or-later. The publisher hash and bounded buffer handling below
//! implement the Windows results independently of Wine's placeholders.

use crate::strings::read_wide_units_z;
use crate::types::{err, LPCWSTR, LPWSTR};
use std::mem::{size_of, size_of_val};

const BAD_PARAMETER: i32 = err::ERROR_INVALID_PARAMETER as i32;
const SHORT_BUFFER: i32 = err::ERROR_INSUFFICIENT_BUFFER as i32;
const PACKAGE_INFORMATION_FULL: u32 = 0x100;
const NAME_MAX: usize = 50;
const RESOURCE_MAX: usize = 30;
const PUBLISHER_ID_LEN: usize = 13;
const PUBLISHER_ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
const PUBLISHER_MAX: usize = 8192;
const FULL_NAME_MAX: usize = 127;
const SEPARATOR: u16 = b'_' as u16;

const ARCHITECTURES: &[(u32, &str)] = &[
    (0, "x86"),
    (5, "arm"),
    (9, "x64"),
    (11, "neutral"),
    (12, "arm64"),
    (14, "x86a64"), // PROCESSOR_ARCHITECTURE_IA32_ON_ARM64
    (0xffff, "unknown"),
];

/// Win64 PACKAGE_ID. All non-null output strings point inside the same
/// caller-owned block, immediately after this fixed-size prefix.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PackageId {
    pub reserved: u32,
    pub architecture: u32,
    pub version: u64,
    pub name: LPWSTR,
    pub publisher: LPWSTR,
    pub resource_id: LPWSTR,
    pub publisher_id: LPWSTR,
}

const _: () = assert!(size_of::<PackageId>() == 48);

// Microsoft Learn, "An overview of Package Identity in Windows apps".
// Package strings have a restricted ASCII alphabet and DOS device exclusions.
fn valid_package_string(units: &[u16]) -> bool {
    let Ok(text) = String::from_utf16(units) else {
        return false;
    };
    if !text
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
        || text.ends_with('.')
    {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("xn--") || lower.contains(".xn--") {
        return false;
    }
    let base = lower.split('.').next().unwrap_or_default();
    !matches!(base, "con" | "prn" | "aux" | "nul")
        && !matches!(
            base.as_bytes(),
            [b'c', b'o', b'm', b'1'..=b'9'] | [b'l', b'p', b't', b'1'..=b'9']
        )
}

fn valid_name(name: &[u16]) -> bool {
    (3..=NAME_MAX).contains(&name.len()) && valid_package_string(name)
}

fn valid_resource(resource: &[u16]) -> bool {
    // Bundles use a single tilde. Ordinary packages may have no resource ID.
    resource == [b'~' as u16] || (resource.len() <= RESOURCE_MAX && valid_package_string(resource))
}

fn valid_publisher_id(id: &[u16]) -> bool {
    id.len() == PUBLISHER_ID_LEN
        && id.iter().all(|&c| {
            u8::try_from(c).is_ok_and(|c| PUBLISHER_ALPHABET.contains(&c.to_ascii_lowercase()))
        })
}

pub(super) fn valid_family(family: &[u16]) -> bool {
    let Some(sep) = family.iter().position(|&c| c == SEPARATOR) else {
        return false;
    };
    valid_name(&family[..sep]) && valid_publisher_id(&family[sep + 1..])
}

fn package_version(text: &[u16]) -> Option<u64> {
    let mut parts = text.split(|&c| c == b'.' as u16);
    let mut version = 0u64;
    for _ in 0..4 {
        let part = parts.next()?;
        if !(1..=5).contains(&part.len()) {
            return None;
        }
        let mut n = 0u16;
        for &c in part {
            let digit = c.checked_sub(b'0' as u16)?;
            if digit > 9 {
                return None;
            }
            n = n.checked_mul(10)?.checked_add(digit)?;
        }
        version = (version << 16) | u64::from(n);
    }
    parts.next().is_none().then_some(version)
}

struct ParsedName<'a> {
    name: &'a [u16],
    version: u64,
    architecture: u32,
    resource: &'a [u16],
    publisher_id: &'a [u16],
}

fn parse_full_name(text: &[u16]) -> Option<ParsedName<'_>> {
    if text.len() > FULL_NAME_MAX {
        return None;
    }
    let mut fields = text.split(|&c| c == SEPARATOR);
    let name = fields.next()?;
    let version = package_version(fields.next()?)?;
    let arch = String::from_utf16(fields.next()?).ok()?;
    let &(architecture, _) = ARCHITECTURES
        .iter()
        .find(|(_, label)| label.eq_ignore_ascii_case(&arch))?;
    let resource = fields.next()?;
    let publisher_id = fields.next()?;
    if fields.next().is_some()
        || !valid_name(name)
        || !valid_resource(resource)
        || !valid_publisher_id(publisher_id)
    {
        return None;
    }
    Some(ParsedName {
        name,
        version,
        architecture,
        resource,
        publisher_id,
    })
}

unsafe fn write_z(dst: LPWSTR, units: &[u16]) {
    std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), dst.cast(), size_of_val(units));
    dst.add(units.len()).write_unaligned(0);
}

pub(super) unsafe fn id_from_name(
    full_name: LPCWSTR,
    flags: u32,
    length: *mut u32,
    output: *mut u8,
) -> i32 {
    if full_name.is_null() || length.is_null() {
        return BAD_PARAMETER;
    }
    let capacity = length.read_unaligned();
    if output.is_null() && capacity != 0 {
        return BAD_PARAMETER;
    }
    let text = read_wide_units_z(full_name, FULL_NAME_MAX + 1);
    let Some(parts) = parse_full_name(&text) else {
        return BAD_PARAMETER;
    };
    if flags != 0 {
        // Full information requires looking up the publisher in a registered
        // package. A full name contains just its irreversible publisher ID.
        return if flags == PACKAGE_INFORMATION_FULL {
            err::ERROR_NOT_FOUND as i32
        } else {
            BAD_PARAMETER
        };
    }

    // All fields were bounded above. The result fits in a few hundred bytes.
    let required = size_of::<PackageId>()
        + (parts.name.len() + parts.resource.len() + PUBLISHER_ID_LEN + 3) * 2;
    length.write_unaligned(required as u32);
    if (capacity as usize) < required {
        return SHORT_BUFFER;
    }

    let name = output.add(size_of::<PackageId>()).cast::<u16>();
    let resource_id = name.add(parts.name.len() + 1);
    let publisher_id = resource_id.add(parts.resource.len() + 1);
    write_z(name, parts.name);
    write_z(resource_id, parts.resource);
    write_z(publisher_id, parts.publisher_id);
    output.cast::<PackageId>().write_unaligned(PackageId {
        reserved: 0,
        architecture: parts.architecture,
        version: parts.version,
        name,
        publisher: std::ptr::null_mut(),
        resource_id,
        publisher_id,
    });
    0
}

fn publisher_id(publisher: &[u16]) -> [u16; PUBLISHER_ID_LEN] {
    // SHA-256 of the UTF-16LE publisher without its terminator. Encode the
    // first 64 bits MSB-first in base 32 with a final low zero bit.
    let bytes: Vec<u8> = publisher.iter().flat_map(|u| u.to_le_bytes()).collect();
    let hash = crate::misc::bcrypt::Digest::Sha256.hash(&bytes);
    let mut bits = hash[..8]
        .iter()
        .fold(0u128, |acc, &b| (acc << 8) | u128::from(b))
        << 1;
    let mut id = [0; PUBLISHER_ID_LEN];
    for digit in id.iter_mut().rev() {
        *digit = u16::from(PUBLISHER_ALPHABET[(bits & 31) as usize]);
        bits >>= 5;
    }
    id
}

pub(super) unsafe fn name_from_id(id: *const PackageId, length: *mut u32, output: LPWSTR) -> i32 {
    if id.is_null() || length.is_null() {
        return BAD_PARAMETER;
    }
    let id = id.read_unaligned();
    if id.reserved != 0 {
        return BAD_PARAMETER;
    }
    let Some(&(_, arch)) = ARCHITECTURES
        .iter()
        .find(|(code, _)| *code == id.architecture)
    else {
        return BAD_PARAMETER;
    };
    let mut text = read_wide_units_z(id.name, NAME_MAX + 1);
    if !valid_name(&text) {
        return BAD_PARAMETER;
    }
    let resource = read_wide_units_z(id.resource_id, RESOURCE_MAX + 1);
    if !valid_resource(&resource) {
        return BAD_PARAMETER;
    }

    let version = id.version;
    let middle = format!(
        "_{}.{}.{}.{}_{}_",
        version >> 48,
        (version >> 32) as u16,
        (version >> 16) as u16,
        version as u16,
        arch,
    );
    text.extend(middle.encode_utf16());
    text.extend_from_slice(&resource);
    text.push(SEPARATOR);
    if id.publisher_id.is_null() {
        let publisher = read_wide_units_z(id.publisher, PUBLISHER_MAX + 1);
        if !(4..=PUBLISHER_MAX).contains(&publisher.len()) {
            return BAD_PARAMETER;
        }
        text.extend_from_slice(&publisher_id(&publisher));
    } else {
        let supplied = read_wide_units_z(id.publisher_id, PUBLISHER_ID_LEN + 1);
        if !valid_publisher_id(&supplied) {
            return BAD_PARAMETER;
        }
        text.extend_from_slice(&supplied);
    }

    // The reverse API counts UTF-16 code units, including the final NUL.
    let capacity = length.read_unaligned();
    let required = (text.len() + 1) as u32;
    length.write_unaligned(required);
    if capacity < required || output.is_null() {
        return SHORT_BUFFER;
    }
    write_z(output, &text);
    0
}

#[cfg(test)]
mod tests {
    use super::super::{PackageFullNameFromId, PackageIdFromFullName};
    use super::*;
    use crate::strings::{from_wide, to_wide, to_wide_z};
    use std::ptr::{null, null_mut};

    #[test]
    fn package_round_trip_preserves_packed_layout_and_odd_addresses() {
        unsafe {
            // Wine dlls/kernel32/tests/version.c checks every architecture and
            // the exact string offsets. Exercise the Win64 ABI at odd addresses.
            for &(code, label) in ARCHITECTURES {
                for resource in ["", "TestResourceId", "~"] {
                    let expected = format!("TestPackage_1.2.3.4_{label}_{resource}_0abcdefghjkme");
                    let input = to_wide(&expected.replace(label, &label.to_ascii_uppercase()));
                    let mut source = [0x7eu8; 258];
                    let full = source.as_mut_ptr().add(1).cast::<u16>();
                    write_z(full, &input);
                    let mut sizes = [0xa5u8; 6];
                    let size = sizes.as_mut_ptr().add(1).cast::<u32>();
                    size.write_unaligned(0);
                    let need = (48 + 2 * (12 + resource.len() + 1 + 14)) as u32;
                    assert_eq!(
                        PackageIdFromFullName(full, 0, size, null_mut()),
                        SHORT_BUFFER
                    );
                    assert_eq!(size.read_unaligned(), need);

                    let mut bytes = [0x5au8; 256];
                    let data = bytes.as_mut_ptr().add(1);
                    size.write_unaligned(need - 1);
                    assert_eq!(PackageIdFromFullName(full, 0, size, data), SHORT_BUFFER);
                    assert_eq!(size.read_unaligned(), need);
                    assert_eq!(bytes, [0x5a; 256]);
                    assert_eq!(PackageIdFromFullName(full, 0, size, data), 0);
                    assert_eq!(size.read_unaligned(), need);
                    let id = data.cast::<PackageId>().read_unaligned();
                    assert_eq!(id.reserved, 0);
                    assert_eq!(id.architecture, code);
                    assert_eq!(id.version, 0x0001_0002_0003_0004);
                    assert!(id.publisher.is_null());
                    assert_eq!(id.name, data.add(48).cast());
                    assert_eq!(id.resource_id, id.name.add(12));
                    assert_eq!(id.publisher_id, id.resource_id.add(resource.len() + 1));
                    assert_eq!(from_wide(id.name), "TestPackage");
                    assert_eq!(from_wide(id.resource_id), resource);
                    assert_eq!(from_wide(id.publisher_id), "0abcdefghjkme");
                    assert_eq!((bytes[0], bytes[need as usize + 1]), (0x5a, 0x5a));

                    size.write_unaligned(0);
                    assert_eq!(
                        PackageFullNameFromId(data.cast(), size, null_mut()),
                        SHORT_BUFFER
                    );
                    let needed_units = expected.len() + 1;
                    assert_eq!(size.read_unaligned() as usize, needed_units);
                    let mut out = [0xccu8; 258];
                    let buffer = out.as_mut_ptr().add(1).cast::<u16>();
                    size.write_unaligned((needed_units - 1) as u32);
                    assert_eq!(
                        PackageFullNameFromId(data.cast(), size, buffer),
                        SHORT_BUFFER
                    );
                    assert_eq!(out, [0xcc; 258]);
                    assert_eq!(PackageFullNameFromId(data.cast(), size, buffer), 0);
                    assert_eq!(from_wide(buffer), expected);
                    assert_eq!((out[0], out[needed_units * 2 + 1]), (0xcc, 0xcc));
                    assert_eq!((sizes[0], sizes[5]), (0xa5, 0xa5));
                }
            }
        }
    }

    #[test]
    fn publisher_id_is_derived_from_utf16_when_absent() {
        unsafe {
            let mut name = to_wide_z("name");
            let mut publisher = to_wide_z("publisher");
            let mut resource = to_wide_z("resourceid");
            let mut id = PackageId {
                reserved: 0,
                architecture: 0,
                version: 0x0001_0002_0003_0004,
                name: name.as_mut_ptr(),
                publisher: publisher.as_mut_ptr(),
                resource_id: resource.as_mut_ptr(),
                publisher_id: null_mut(),
            };
            let mut out = [0u16; 128];
            let mut size = out.len() as u32;
            assert_eq!(PackageFullNameFromId(&id, &mut size, out.as_mut_ptr()), 0);
            assert_eq!(
                from_wide(out.as_ptr()),
                "name_1.2.3.4_x86_resourceid_0mk95qz5wh294"
            );
            let mut publisher = to_wide_z(
                "CN=Microsoft Corporation, O=Microsoft Corporation, L=Redmond, S=Washington, C=US",
            );
            id.publisher = publisher.as_mut_ptr();
            id.resource_id = null_mut();
            id.version = u64::MAX;
            size = out.len() as u32;
            assert_eq!(PackageFullNameFromId(&id, &mut size, out.as_mut_ptr()), 0);
            assert_eq!(
                from_wide(out.as_ptr()),
                "name_65535.65535.65535.65535_x86__8wekyb3d8bbwe"
            );
            let mut supplied = to_wide_z("1234567890abc");
            id.publisher_id = supplied.as_mut_ptr();
            assert_eq!(PackageFullNameFromId(&id, &mut size, out.as_mut_ptr()), 0);
            assert!(from_wide(out.as_ptr()).ends_with("__1234567890abc"));
            id.architecture = u32::MAX;
            assert_eq!(
                PackageFullNameFromId(&id, &mut size, null_mut()),
                BAD_PARAMETER
            );
            id.architecture = 9;
            id.publisher = null_mut();
            id.publisher_id = null_mut();
            assert_eq!(
                PackageFullNameFromId(&id, &mut size, null_mut()),
                BAD_PARAMETER
            );
        }
    }

    #[test]
    fn malformed_names_and_invalid_buffers_leave_outputs_intact() {
        unsafe {
            let mut bytes = [0x5au8; 256];
            let data = bytes.as_mut_ptr();
            let mut size = 256;
            let good = to_wide_z("TestPackage_1.2.3.4_x64__0abcdefghjkme");
            assert_eq!(
                PackageIdFromFullName(good.as_ptr(), 0, null_mut(), data),
                BAD_PARAMETER
            );
            assert_eq!(
                PackageIdFromFullName(good.as_ptr(), 0, &mut size, null_mut()),
                BAD_PARAMETER
            );
            assert_eq!(
                PackageIdFromFullName(null(), 0, &mut size, data),
                BAD_PARAMETER
            );
            assert_eq!(
                PackageFullNameFromId(null(), &mut size, null_mut()),
                BAD_PARAMETER
            );
            assert_eq!(
                PackageIdFromFullName(good.as_ptr(), 1, &mut size, data),
                BAD_PARAMETER
            );
            assert_eq!(
                PackageIdFromFullName(good.as_ptr(), 0x100, &mut size, data),
                err::ERROR_NOT_FOUND as i32
            );
            for invalid in [
                "a_1.2.3.4_x64__0abcdefghjkme",
                "Bad Name_1.2.3.4_x64__0abcdefghjkme",
                "Com1.name_1.2.3.4_x64__0abcdefghjkme",
                "Example.xN--name_1.2.3.4_x64__0abcdefghjkme",
                "TestPackage_1.2.3.4_x64_bad/id_0abcdefghjkme",
                "TestPackage_1.2.3.4_x64__0abcdefghjkmi",
                "TestPackage_1.2.3.4_x64_0abcdefghjkme",
                "TestPackage_1.2.3.4_x64__0abcdefghjkme_",
                "TestPackage_1.2.3.4_x64__abcdefghjkme",
                "TestPackage_1.2.3.4_x64__0abcdefghjkmee",
                "TestPackage_1.2.3.4_bad__0abcdefghjkme",
                "TestPackage_1.2.3_x64__0abcdefghjkme",
                "TestPackage_1.2.3.4.5_x64__0abcdefghjkme",
                "TestPackage_1.2.3.65536_x64__0abcdefghjkme",
                "TestPackage_1.-1.3.4_x64__0abcdefghjkme",
                "TestPackage_1..3.4_x64__0abcdefghjkme",
            ] {
                assert_eq!(
                    PackageIdFromFullName(to_wide_z(invalid).as_ptr(), 0, &mut size, data),
                    BAD_PARAMETER,
                    "{invalid}"
                );
            }
            assert_eq!(size, 256);
            assert_eq!(bytes, [0x5a; 256]);
        }
    }
}
