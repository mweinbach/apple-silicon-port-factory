// SPDX-License-Identifier: LGPL-2.1-or-later
// English installer strings adapted from Wine 12.0-rc2 dlls/msi/msi.rc,
// copyright 2005 Mike McCormack. Resource indexing follows dlls/msi/msi.c,
// copyright 2002-2005 Mike McCormack for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::*;

const HELP: &str = concat!(
    "Windows Installer %s\n\nUsage:\nmsiexec command {required parameter} [optional parameter]\n\n",
    "Install a product:\n\t/i {package|product_code} [property]\n",
    "\t/package {package|product_code} [property]\n\t/a package [property]\n",
    "Repair an installation:\n\t/f[p|o|e|d|c|a|u|m|s|v] {package|product_code}\n",
    "Uninstall a product:\n\t/uninstall {package|product_code} [property]\n\t/x {package|product_code} [property]\n",
    "Advertise a product:\n\t/j[u|m] package [/t transform] [/g languageid]\n",
    "Apply a patch:\n\t/p patch_package [property]\n\t/p patch_package /a package [property]\n",
    "Log and user interface modifiers for the above commands:\n",
    "\t/l[*][i|w|e|a|r|u|c|m|o|p|v|][+|!] log_file\n\t/q{|n|b|r|f|n+|b+|b-}\n",
    "Register the MSI Service:\n\t/y\nUnregister the MSI Service:\n\t/z\n",
    "Display this help:\n\t/help\n\t/?\n"
);

fn resource(id: u32) -> &'static str {
    // MsiLoadString resolves RT_STRING block 1, indexed by the low nibble.
    // Empty slots in an existing block hold a zero-length string.
    match id & 15 {
        4 => "The specified installation package could not be opened. Please check the file path and try again.",
        5 => "path %s not found",
        9 => "insert disk %s",
        10 => HELP,
        11 => "enter which folder contains %s",
        12 => "install source for feature missing",
        13 => "network drive for feature missing",
        14 => "feature from:",
        15 => "choose which folder contains %s",
        _ => "",
    }
}

pub(super) fn error_message(id: i32) -> Option<&'static str> {
    Some(match id {
        0 => "{{Fatal error: }}",
        1 => "{{Error [1]. }}",
        2 => "Warning [1].",
        4 => "Info [1].",
        5 => "The installer has encountered an unexpected error installing this package. This may indicate a problem with this package. The error code is [1]. {{The arguments are: [2], [3], [4]}}",
        7 => "{{Disk full: }}",
        8 => "Action [Time]: [1]. [2]",
        11 => "Message type: [1], Argument: [2]{, [3]}",
        12 => "=== Logging started: [Date]  [Time] ===",
        14 => "Action start [Time]: [1].",
        15 => "Action ended [Time]: [1]. Return value [2].",
        1302 => "Please insert the disk: [2]",
        1311 => "Source file not found{{(cabinet)}}: [2]. Verify that the file exists and that you can access it.",
        _ => return None,
    })
}

unsafe fn load<T>(
    id: u32,
    buffer: *mut T,
    capacity: i32,
    language: u16,
    write: unsafe fn(&str, *mut T, usize) -> (bool, usize),
) -> u16 {
    let language = if language == 0 {
        crate::kernel32::string::GetUserDefaultLangID()
    } else {
        language
    };
    let text = resource(id);
    // These resources are ASCII, so both UTF-16 and the guest ACP require
    // the same number of characters. Reject short buffers without truncating.
    if !matches!(language, 0x409 | 9)
        || capacity <= text.len() as i32
        || buffer.is_null()
        || crate::kernel32::memory::inaccessible(
            buffer as usize,
            (text.len() + 1) * std::mem::size_of::<T>(),
            true,
        )
        .is_some()
    {
        return 0;
    }
    if write(text, buffer, capacity as usize).0 {
        language
    } else {
        0
    }
}

pub unsafe extern "win64" fn MsiLoadStringA(
    _installer: MSIHANDLE,
    id: u32,
    buffer: LPSTR,
    capacity: i32,
    language: u16,
) -> u16 {
    load(
        id,
        buffer,
        capacity,
        language,
        crate::strings::write_ansi_buf,
    )
}

pub unsafe extern "win64" fn MsiLoadStringW(
    _installer: MSIHANDLE,
    id: u32,
    buffer: LPWSTR,
    capacity: i32,
    language: u16,
) -> u16 {
    load(
        id,
        buffer,
        capacity,
        language,
        crate::strings::write_wide_buf,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resources_copy_only_a_complete_string_and_report_language() {
        unsafe {
            let mut bytes = [0xce; 80];
            let w = bytes.as_mut_ptr().add(1).cast::<u16>();
            let value = resource(5);
            let len = value.len() as i32;
            for capacity in [i32::MIN, -1, 0, len] {
                assert_eq!(MsiLoadStringW(!0, 5, w, capacity, 0), 0);
            }
            assert_eq!(MsiLoadStringW(!0, 5, w, 39, 0xffff), 0);
            assert_eq!(bytes, [0xce; 80]);
            assert_eq!(MsiLoadStringW(!0, 5, w, len + 1, 0), 0x409);
            assert_eq!(read_wide_z(w, 39), value);
            assert_eq!(bytes[0], 0xce);
            assert_eq!(bytes[1 + 2 * (value.len() + 1)], 0xce);
            bytes.fill(0xce);
            let a = bytes.as_mut_ptr();
            assert_eq!(MsiLoadStringA(!0, 9, a, 14, 0x409), 0);
            assert_eq!(bytes[0], 0xce);
            assert_eq!(MsiLoadStringA(!0, 9, a, 15, 0x409), 0x409);
            assert_eq!(read_ansi_z(a, 80), "insert disk %s");
            assert_eq!(bytes[15], 0xce);
            assert_eq!(MsiLoadStringA(!0, 10, std::ptr::null_mut(), 4096, 0), 0);
        }
    }
}
