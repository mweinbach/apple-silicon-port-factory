//! Matching-file XML collection (`SdbGrabMatchingInfo`, `SdbGrabMatchingInfoEx`).
//!
//! Primary references:
//! - Geoff Chappell, "SdbGrabMatchingInfo", "SdbGrabMatchingInfoEx", and
//!   "Matching Information Filter" (`studies/windows/win32/apphelp/api/grabmi/`).
//! - Microsoft Learn devnotes: `SdbGetFileAttributes`, `SdbFormatAttribute`, `ATTRINFO`.

use super::*;
use crate::kernel32::file::{CreateFileW, SetFilePointerEx, WriteFile};
use crate::kernel32::memory::read_terminated_text;
use crate::kernel32::threads::CloseHandle;
use crate::teb::last_error;

const GRABMI_FILTER_NORMAL: u32 = 0;
const GRABMI_FILTER_PRIVACY: u32 = 1;
const GRABMI_FILTER_DRIVERS: u32 = 2;
const GRABMI_FILTER_VERBOSE: u32 = 3;
const GRABMI_FILTER_SYSTEM: u32 = 4;
const GRABMI_FILTER_THISFILEONLY: u32 = 5;

const GRABMI_FLAG_NO_CLOSE_DATABASE: u32 = 0x1000_0000;
const GRABMI_FLAG_APPEND: u32 = 0x2000_0000;
const GRABMI_FLAG_LIMIT_25: u32 = 0x4000_0000;
const GRABMI_FLAG_NO_SUBDIRS: u32 = 0x8000_0000;

const MAX_RECURSION_DEPTH: usize = 3;
const MAX_OTHER_FILES_PER_DIR: usize = 10;
const XML_CALLBACK_BUF_CHARS: usize = 0x1000;
const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

const SYSTEM_DLLS: &[&str] = &[
    "ntdll.dll",
    "user32.dll",
    "kernel32.dll",
    "gdi32.dll",
    "wininet.dll",
    "winsock.dll",
    "advapi32.dll",
    "shell32.dll",
    "ole32.dll",
    "oleaut32.dll",
    "repcrt32.dll",
];

fn filter_name(kind: u32) -> Option<&'static str> {
    match kind {
        GRABMI_FILTER_NORMAL => Some("GRABMI_FILTER_NORMAL"),
        GRABMI_FILTER_PRIVACY => Some("GRABMI_FILTER_PRIVACY"),
        GRABMI_FILTER_DRIVERS => Some("GRABMI_FILTER_DRIVERS"),
        GRABMI_FILTER_VERBOSE => Some("GRABMI_FILTER_VERBOSE"),
        GRABMI_FILTER_SYSTEM => Some("GRABMI_FILTER_SYSTEM"),
        GRABMI_FILTER_THISFILEONLY => Some("GRABMI_FILTER_THISFILEONLY"),
        _ => None,
    }
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn format_version_qword(v: u64) -> String {
    format!(
        "{}.{}.{}.{}",
        (v >> 48) as u16,
        (v >> 32) as u16,
        (v >> 16) as u16,
        v as u16
    )
}

fn format_unix_timestamp_utc(ts: u32) -> String {
    let days = (ts as i64) / 86_400;
    let rem = ts % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let (year, month, day) = crate::kernel32::time::civil_from_days(days);
    format!("{month:02}/{day:02}/{year:04} {hour:02}:{min:02}:{sec:02}")
}

fn format_attribute_xml(attr: &file::Attribute) -> Option<String> {
    if attr.flags != 1 {
        return None;
    }
    let name = tag_name_str(attr.id);
    if name == "InvalidTag" {
        return None;
    }
    let value = match attr.id {
        TAG_BIN_FILE_VERSION
        | TAG_BIN_PRODUCT_VERSION
        | TAG_UPTO_BIN_FILE_VERSION
        | TAG_UPTO_BIN_PRODUCT_VERSION => format_version_qword(attr.value),
        TAG_LINK_DATE | TAG_UPTO_LINK_DATE => format_unix_timestamp_utc(attr.value as u32),
        tag if (tag & TAG_TYPE_MASK) == TAG_TYPE_DWORD => {
            format!("0x{:X}", attr.value as u32)
        }
        tag if (tag & TAG_TYPE_MASK) == TAG_TYPE_QWORD => {
            format!("0x{:X}", attr.value)
        }
        tag if matches!(tag & TAG_TYPE_MASK, TAG_TYPE_STRINGREF | TAG_TYPE_STRING) => {
            if attr.value == 0 {
                return None;
            }
            let text = unsafe { crate::strings::read_wide_z(attr.value as *const u16, 4096) };
            escape_xml(&text)
        }
        _ => return None,
    };
    Some(format!(r#"{name}="{value}""#))
}

fn format_file_element(filter_type: u32, rel_name: &str, attrs: &file::FileAttributes) -> String {
    let elem = if filter_type == GRABMI_FILTER_DRIVERS {
        "SYS"
    } else {
        "MATCHING_FILE"
    };
    let mut tag = format!(r#"<{elem} NAME="{}""#, escape_xml(rel_name));
    for attr in &attrs.items {
        if filter_type == GRABMI_FILTER_DRIVERS
            && !matches!(
                attr.id,
                TAG_BIN_PRODUCT_VERSION
                    | TAG_UPTO_BIN_PRODUCT_VERSION
                    | TAG_LINK_DATE
                    | TAG_UPTO_LINK_DATE
            )
        {
            continue;
        }
        if let Some(piece) = format_attribute_xml(attr) {
            tag.push(' ');
            tag.push_str(&piece);
        }
    }
    tag.push_str(" />");
    tag
}

fn append_utf16le(out: &mut Vec<u8>, text: &str) -> Result<(), u32> {
    let needed = text.encode_utf16().count() * 2;
    if needed > MAX_OUTPUT_BYTES.saturating_sub(out.len()) {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    for u in text.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    Ok(())
}

fn has_primary_normal_ext(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".exe")
        || lower.ends_with(".icd")
        || lower.ends_with("._mp")
        || lower.ends_with(".msi")
        || lower.ends_with(".dll")
}

fn has_driver_ext(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".sys")
}

struct FileGuard(HANDLE);

impl Drop for FileGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

fn write_all_handle(handle: HANDLE, bytes: &[u8]) -> Result<(), u32> {
    let mut offset = 0usize;
    while offset < bytes.len() {
        let chunk = (bytes.len() - offset).min(u32::MAX as usize) as u32;
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                handle,
                bytes.as_ptr().add(offset).cast(),
                chunk,
                &mut written,
                std::ptr::null_mut(),
            )
        };
        if ok == FALSE {
            return Err(last_error());
        }
        if written == 0 {
            return Err(29); // ERROR_WRITE_FAULT
        }
        offset += written as usize;
    }
    Ok(())
}

struct ScanState<'a> {
    filter_type: u32,
    limit_25: bool,
    no_subdirs: bool,
    out_win_path: &'a str,
    callback: usize,
    context: *mut c_void,
    matched_count: usize,
    aborted: bool,
    xml_bytes: Vec<u8>,
}

impl<'a> ScanState<'a> {
    fn emit_file(&mut self, full_win_path: &str, rel_win_path: &str) -> Result<(), u32> {
        let mut attrs = file::collect_file_attributes(full_win_path).unwrap_or_default();
        let tag_str = format_file_element(self.filter_type, rel_win_path, &attrs);

        let final_tag = if self.callback != 0 {
            let full_wide = to_wide_z(full_win_path);
            let rel_prefix_len = if full_win_path.ends_with(rel_win_path) {
                let byte_off = full_win_path.len() - rel_win_path.len();
                full_win_path[..byte_off].encode_utf16().count()
            } else {
                0
            };
            let rel_ptr = unsafe { full_wide.as_ptr().add(rel_prefix_len) };

            let mut xml_buf = vec![0u16; XML_CALLBACK_BUF_CHARS];
            for (dst, src) in xml_buf
                .iter_mut()
                .take(XML_CALLBACK_BUF_CHARS - 1)
                .zip(tag_str.encode_utf16())
            {
                *dst = src;
            }
            let attrs_ptr = if attrs.items.is_empty() {
                std::ptr::null_mut()
            } else {
                attrs.items.as_mut_ptr()
            };
            // Invoke guest callback with zero internal locks held.
            let keep = unsafe {
                crate::call_guest8(
                    self.callback,
                    self.context as u64,
                    full_wide.as_ptr() as u64,
                    rel_ptr as u64,
                    attrs_ptr as u64,
                    xml_buf.as_mut_ptr() as u64,
                    0,
                    0,
                    0,
                ) as i32
            };
            let edited = unsafe {
                crate::strings::read_wide_z(xml_buf.as_ptr(), XML_CALLBACK_BUF_CHARS)
            };
            if keep == 0 {
                self.aborted = true;
            }
            edited
        } else {
            tag_str
        };

        append_utf16le(&mut self.xml_bytes, "    ")?;
        append_utf16le(&mut self.xml_bytes, &final_tag)?;
        append_utf16le(&mut self.xml_bytes, "\r\n")?;
        self.matched_count += 1;
        Ok(())
    }

    fn scan_dir(
        &mut self,
        dir_win: &str,
        dir_host: &std::path::Path,
        rel_prefix: &str,
        depth: usize,
    ) -> Result<(), u32> {
        let Ok(read_dir) = std::fs::read_dir(dir_host) else {
            return if depth == 0 {
                Err(ERROR_PATH_NOT_FOUND)
            } else {
                Ok(())
            };
        };

        let mut files: Vec<(String, std::path::PathBuf)> = Vec::new();
        let mut subdirs: Vec<(String, std::path::PathBuf)> = Vec::new();
        for entry in read_dir.flatten() {
            let Ok(meta) = entry.path().symlink_metadata() else {
                continue;
            };
            if meta.is_symlink() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if meta.is_file() {
                files.push((name, entry.path()));
            } else if meta.is_dir() {
                subdirs.push((name, entry.path()));
            }
        }
        files.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));
        subdirs.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));

        let mut other_count = 0usize;
        for (name, _) in files {
            if self.aborted || (self.limit_25 && self.matched_count >= 25) {
                return Ok(());
            }
            let full_win = format!(r"{dir_win}\{name}");
            if full_win.eq_ignore_ascii_case(self.out_win_path) {
                continue;
            }
            let include = match self.filter_type {
                GRABMI_FILTER_NORMAL => {
                    if has_primary_normal_ext(&name) {
                        true
                    } else if other_count < MAX_OTHER_FILES_PER_DIR {
                        other_count += 1;
                        true
                    } else {
                        false
                    }
                }
                GRABMI_FILTER_PRIVACY => has_primary_normal_ext(&name),
                GRABMI_FILTER_DRIVERS => {
                    if has_driver_ext(&name) {
                        true
                    } else if other_count < MAX_OTHER_FILES_PER_DIR {
                        other_count += 1;
                        true
                    } else {
                        false
                    }
                }
                GRABMI_FILTER_VERBOSE => true,
                GRABMI_FILTER_SYSTEM => SYSTEM_DLLS
                    .iter()
                    .any(|dll| name.eq_ignore_ascii_case(dll)),
                _ => false,
            };
            if !include {
                continue;
            }
            let rel = if rel_prefix.is_empty() {
                name
            } else {
                format!(r"{rel_prefix}\{name}")
            };
            self.emit_file(&full_win, &rel)?;
        }

        if self.aborted
            || self.no_subdirs
            || depth >= MAX_RECURSION_DEPTH
            || matches!(
                self.filter_type,
                GRABMI_FILTER_SYSTEM | GRABMI_FILTER_THISFILEONLY
            )
            || (self.limit_25 && self.matched_count >= 25)
        {
            return Ok(());
        }

        for (name, host_path) in subdirs {
            if self.aborted || (self.limit_25 && self.matched_count >= 25) {
                break;
            }
            let child_win = format!(r"{dir_win}\{name}");
            let child_rel = if rel_prefix.is_empty() {
                name
            } else {
                format!(r"{rel_prefix}\{name}")
            };
            self.scan_dir(&child_win, &host_path, &child_rel, depth + 1)?;
        }
        Ok(())
    }
}

/// Collects matching file attributes into a UTF-16LE XML file with optional per-file callback.
///
/// Geoff Chappell (`studies/windows/win32/apphelp/api/grabmi/sdbgrabmatchinginfoex.htm`):
/// `INT WINAPI SdbGrabMatchingInfoEx(PCWSTR szExe, DWORD dwFilter, PCWSTR szFile,
///     BOOL (*lpCallback)(PVOID, PCWSTR, PCWSTR, ATTRINFO*, PCWSTR), PVOID lpContext)`.
/// Returns `1` on success, `0` on failure, `-1` when aborted by callback.
pub unsafe extern "win64" fn SdbGrabMatchingInfoEx(
    exe_path: LPCWSTR,
    filter: u32,
    out_file: LPCWSTR,
    callback: usize,
    context: *mut c_void,
) -> i32 {
    let filter_type = filter & 0xFFFF;
    let Some(filter_label) = filter_name(filter_type) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };

    let Ok(raw_out) = read_terminated_text(out_file as usize, true, 32768) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let (out_win_path, out_host_path) = match file::resolve_guest_host(&raw_out, false) {
        Ok(pair) => pair,
        Err(code) => {
            set_last_error(code);
            return 0;
        }
    };
    if out_host_path.is_dir()
        || crate::path::is_protected_host_remove_or_rename(&out_host_path)
        || !out_host_path.parent().is_some_and(|p| p.is_dir())
    {
        set_last_error(ERROR_ACCESS_DENIED);
        return 0;
    }

    let (search_win_dir, search_host_dir, exe_name, single_file) =
        if filter_type == GRABMI_FILTER_SYSTEM {
            let sys_win = r"C:\Windows\System32";
            let Ok((win_dir, host_dir)) = file::resolve_guest_host(sys_win, true) else {
                set_last_error(ERROR_PATH_NOT_FOUND);
                return 0;
            };
            if !host_dir.is_dir() {
                set_last_error(ERROR_PATH_NOT_FOUND);
                return 0;
            }
            (
                win_dir.trim_end_matches('\\').to_owned(),
                host_dir,
                String::from("SYSTEM INFO"),
                None,
            )
        } else {
            let Ok(raw_exe) = read_terminated_text(exe_path as usize, true, 32768) else {
                set_last_error(ERROR_INVALID_PARAMETER);
                return 0;
            };
            let (abs_win, host_path) = match file::resolve_guest_host(&raw_exe, true) {
                Ok(pair) => pair,
                Err(code) => {
                    set_last_error(code);
                    return 0;
                }
            };
            if host_path.is_dir() {
                if filter_type == GRABMI_FILTER_THISFILEONLY {
                    set_last_error(ERROR_INVALID_PARAMETER);
                    return 0;
                }
                (
                    abs_win.trim_end_matches('\\').to_owned(),
                    host_path,
                    String::from("Exe Not Specified"),
                    None,
                )
            } else if host_path.is_file() {
                let Some((parent_win, leaf_name)) = abs_win.rsplit_once('\\') else {
                    set_last_error(ERROR_INVALID_PARAMETER);
                    return 0;
                };
                let Some(parent_host) = host_path.parent() else {
                    set_last_error(ERROR_PATH_NOT_FOUND);
                    return 0;
                };
                let single = if filter_type == GRABMI_FILTER_THISFILEONLY {
                    Some((abs_win.clone(), leaf_name.to_owned()))
                } else {
                    None
                };
                (
                    parent_win.to_owned(),
                    parent_host.to_path_buf(),
                    leaf_name.to_owned(),
                    single,
                )
            } else {
                set_last_error(ERROR_FILE_NOT_FOUND);
                return 0;
            }
        };

    let append_mode = (filter & GRABMI_FLAG_APPEND) != 0;
    let no_close_db = (filter & GRABMI_FLAG_NO_CLOSE_DATABASE) != 0;

    let creation = if append_mode { 4u32 /* OPEN_ALWAYS */ } else { 2u32 /* CREATE_ALWAYS */ };
    let handle = CreateFileW(
        to_wide_z(&out_win_path).as_ptr(),
        0x4000_0000, // GENERIC_WRITE
        0,
        std::ptr::null_mut(),
        creation,
        0,
        NULL,
    );
    if handle == INVALID_HANDLE_VALUE {
        return 0;
    }
    let _guard = FileGuard(handle);
    if append_mode {
        let mut pos = 0i64;
        if SetFilePointerEx(handle, 0, &mut pos, 2 /* FILE_END */) == FALSE {
            return 0;
        }
    }

    let mut scan = ScanState {
        filter_type,
        limit_25: (filter & GRABMI_FLAG_LIMIT_25) != 0,
        no_subdirs: (filter & GRABMI_FLAG_NO_SUBDIRS) != 0,
        out_win_path: &out_win_path,
        callback,
        context,
        matched_count: 0,
        aborted: false,
        xml_bytes: Vec::with_capacity(4096),
    };

    let run_res = (|| -> Result<(), u32> {
        if !append_mode {
            scan.xml_bytes.extend_from_slice(&[0xFF, 0xFE]); // UTF-16LE BOM
            append_utf16le(
                &mut scan.xml_bytes,
                "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n<DATABASE>\r\n",
            )?;
        }
        append_utf16le(
            &mut scan.xml_bytes,
            &format!(
                "<EXE NAME=\"{}\" FILTER=\"{}\">\r\n",
                escape_xml(&exe_name),
                filter_label
            ),
        )?;

        if let Some((full_win, rel_name)) = single_file {
            scan.emit_file(&full_win, &rel_name)?;
        } else {
            scan.scan_dir(&search_win_dir, &search_host_dir, "", 0)?;
        }

        append_utf16le(&mut scan.xml_bytes, "</EXE>\r\n")?;
        if !no_close_db {
            append_utf16le(&mut scan.xml_bytes, "</DATABASE>\r\n")?;
        }
        write_all_handle(handle, &scan.xml_bytes)
    })();

    if let Err(code) = run_res {
        set_last_error(code);
        return 0;
    }
    if scan.aborted {
        -1
    } else {
        1
    }
}

/// Collects matching file attributes into a UTF-16LE XML file without a callback.
///
/// Geoff Chappell (`studies/windows/win32/apphelp/api/grabmi/sdbgrabmatchinginfo.htm`):
/// `BOOL WINAPI SdbGrabMatchingInfo(PCWSTR szExe, DWORD dwFilter, PCWSTR szFile)`.
pub unsafe extern "win64" fn SdbGrabMatchingInfo(
    exe_path: LPCWSTR,
    filter: u32,
    out_file: LPCWSTR,
) -> BOOL {
    if SdbGrabMatchingInfoEx(exe_path, filter, out_file, 0, std::ptr::null_mut()) == 1 {
        TRUE
    } else {
        FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_utf16le_xml(path: &std::path::Path) -> String {
        let bytes = std::fs::read(path).unwrap();
        assert!(bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE);
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&units).unwrap()
    }

    fn make_minimal_pe(timestamp: u32, checksum: u32) -> Vec<u8> {
        let mut buf = vec![0u8; 0x200];
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        buf[0x80..0x84].copy_from_slice(b"PE\0\0");
        buf[0x88..0x8c].copy_from_slice(&timestamp.to_le_bytes());
        buf[0x94..0x96].copy_from_slice(&0xF0u16.to_le_bytes()); // SizeOfOptionalHeader
        buf[0x98..0x9a].copy_from_slice(&0x020bu16.to_le_bytes()); // PE32+
        buf[0x98 + 44..0x98 + 46].copy_from_slice(&1u16.to_le_bytes()); // MajorImageVersion
        buf[0x98 + 46..0x98 + 48].copy_from_slice(&2u16.to_le_bytes()); // MinorImageVersion
        buf[0x98 + 64..0x98 + 68].copy_from_slice(&checksum.to_le_bytes());
        buf
    }

    #[test]
    fn grab_matching_info_filters_append_and_callback_abort() {
        let dir = std::env::temp_dir().join(format!("apphelp_grabmi_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\grabmi-test", &dir);

        std::fs::write(dir.join("game.exe"), make_minimal_pe(0, 0x1234)).unwrap();
        std::fs::write(dir.join("helper.dll"), make_minimal_pe(86_400, 0x5678)).unwrap();
        std::fs::write(dir.join("driver.sys"), make_minimal_pe(172_800, 0x9999)).unwrap();
        std::fs::write(dir.join("readme.txt"), b"hello world 1234").unwrap();
        std::fs::write(sub.join("nested.dll"), make_minimal_pe(0, 0xABCD)).unwrap();

        let exe = to_wide_z(r"Q:\grabmi-test\game.exe");
        let out_priv = to_wide_z(r"Q:\grabmi-test\privacy.xml");
        let out_drv = to_wide_z(r"Q:\grabmi-test\drivers.xml");
        let out_multi = to_wide_z(r"Q:\grabmi-test\multi.xml");
        let out_cb = to_wide_z(r"Q:\grabmi-test\callback.xml");

        unsafe {
            // Invalid filter and missing/directory inputs fail cleanly.
            assert_eq!(SdbGrabMatchingInfo(exe.as_ptr(), 99, out_priv.as_ptr()), FALSE);
            assert_eq!(
                SdbGrabMatchingInfo(
                    to_wide_z(r"Q:\grabmi-test").as_ptr(),
                    GRABMI_FILTER_THISFILEONLY,
                    out_priv.as_ptr()
                ),
                FALSE
            );
            assert_eq!(SdbGrabMatchingInfo(exe.as_ptr(), GRABMI_FILTER_NORMAL, std::ptr::null()), FALSE);

            // PRIVACY includes .exe/.dll (and nested.dll) and excludes readme.txt / driver.sys.
            assert_eq!(
                SdbGrabMatchingInfo(exe.as_ptr(), GRABMI_FILTER_PRIVACY, out_priv.as_ptr()),
                TRUE
            );
            let xml_priv = read_utf16le_xml(&dir.join("privacy.xml"));
            assert!(xml_priv.contains(r#"<EXE NAME="game.exe" FILTER="GRABMI_FILTER_PRIVACY">"#));
            assert!(xml_priv.contains(r#"<MATCHING_FILE NAME="game.exe""#));
            assert!(xml_priv.contains(r#"PE_CHECKSUM="0x1234""#));
            assert!(xml_priv.contains(r#"LINK_DATE="01/01/1970 00:00:00""#));
            assert!(xml_priv.contains(r#"NAME="helper.dll""#));
            assert!(xml_priv.contains(r#"NAME="sub\nested.dll""#));
            assert!(!xml_priv.contains("readme.txt"));
            assert!(xml_priv.ends_with("</DATABASE>\r\n"));

            // DRIVERS emits <SYS ... /> with LINK_DATE/UPTO_LINK_DATE and without SIZE.
            assert_eq!(
                SdbGrabMatchingInfo(
                    exe.as_ptr(),
                    GRABMI_FILTER_DRIVERS | GRABMI_FLAG_NO_SUBDIRS,
                    out_drv.as_ptr()
                ),
                TRUE
            );
            let xml_drv = read_utf16le_xml(&dir.join("drivers.xml"));
            assert!(xml_drv.contains(r#"<SYS NAME="driver.sys""#));
            assert!(xml_drv.contains(r#"LINK_DATE="01/03/1970 00:00:00""#));
            assert!(!xml_drv.contains("SIZE="));
            assert!(!xml_drv.contains("nested.dll"));

            // Two-call NO_CLOSE_DATABASE + APPEND builds one <DATABASE> with two <EXE> entries.
            assert_eq!(
                SdbGrabMatchingInfo(
                    exe.as_ptr(),
                    GRABMI_FILTER_THISFILEONLY | GRABMI_FLAG_NO_CLOSE_DATABASE,
                    out_multi.as_ptr()
                ),
                TRUE
            );
            let partial = read_utf16le_xml(&dir.join("multi.xml"));
            assert!(!partial.contains("</DATABASE>"));
            assert_eq!(
                SdbGrabMatchingInfo(
                    to_wide_z(r"Q:\grabmi-test\helper.dll").as_ptr(),
                    GRABMI_FILTER_THISFILEONLY | GRABMI_FLAG_APPEND,
                    out_multi.as_ptr()
                ),
                TRUE
            );
            let combined = read_utf16le_xml(&dir.join("multi.xml"));
            assert_eq!(combined.matches("<DATABASE>").count(), 1);
            assert_eq!(combined.matches("</DATABASE>").count(), 1);
            assert_eq!(combined.matches("<EXE ").count(), 2);

            // Callback edits XmlTag on first file and aborts (-1) on second file.
            unsafe extern "win64" fn test_cb(
                ctx: u64,
                _full: u64,
                _rel: u64,
                _attrs: u64,
                xml_tag: u64,
                _a6: u64,
                _a7: u64,
                _a8: u64,
            ) -> u64 {
                let counter = &*(ctx as *const AtomicUsize);
                let idx = counter.fetch_add(1, Ordering::SeqCst);
                if idx == 0 {
                    let custom = to_wide_z(r#"<MATCHING_FILE NAME="edited.exe" />"#);
                    std::ptr::copy_nonoverlapping(custom.as_ptr(), xml_tag as *mut u16, custom.len());
                    1
                } else {
                    0
                }
            }

            let count = AtomicUsize::new(0);
            let rc = SdbGrabMatchingInfoEx(
                exe.as_ptr(),
                GRABMI_FILTER_PRIVACY,
                out_cb.as_ptr(),
                test_cb as *const () as usize,
                (&count as *const AtomicUsize).cast_mut().cast(),
            );
            assert_eq!(rc, -1);
            assert_eq!(count.load(Ordering::SeqCst), 2);
            let xml_cb = read_utf16le_xml(&dir.join("callback.xml"));
            assert!(xml_cb.contains(r#"<MATCHING_FILE NAME="edited.exe" />"#));
            assert_eq!(xml_cb.matches("<MATCHING_FILE ").count(), 2);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
