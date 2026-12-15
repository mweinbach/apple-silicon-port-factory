//! Windows `apphelp.dll` AppHelp dialog launch exports replacing Wine 12
//! `db/wine12_exports.tsv` stub rows:
//! - `SdbShowApphelpDialog`
//! - `SdbShowApphelpFromQuery`
//!
//! # Static retail ABI & behavioral evidence
//! Verified read-only via PE headers, CodeView RSDS GUID/age matching, PDB
//! `S_PUB32` symbol resolution, and `llvm-objdump -d` against retail Microsoft
//! binaries in isolated scratch directories:
//! 1. **Windows 11 24H2 x64 `apphelp.dll` `10.0.26100.712`**
//!    (Machine `0x8664`, `TimeDateStamp 0x8F2BC02F`, `SizeOfImage 0xA0000`,
//!    `ImageBase 0x180000000`, SHA-256
//!    `a322063c041e93490b4a0c37e358866b0b6181e672b47653e65a17e5e09aacf9`) with
//!    matching **`apphelp.pdb`** (GUID `{8F1E9F98-0DAB-4A9E-7C39-1EF6A9F3681C}`,
//!    Age `1`, SHA-256
//!    `f0a02c73e37a1bc022e79d48c6221356a55e2504a2025238b2b224abca588558`):
//!    - `SdbShowApphelpDialog` (ord #230, RVA `0x46b40`, 4-arg Win64):
//!      opens `(hsdb, pdb)` via `SdbOpenDbFromGuid(&pApphelpInfo->guidDB [+0x24], uImageType, &hsdb, &pdb)`,
//!      clears optional `*phProcess = NULL`, invokes
//!      `SdbpShowApphelpDialog(pApphelpInfo->pszExeName [+0x08], pdb, pApphelpInfo->tiExe [+0x20], TRUE, pbBlock)`,
//!      and always calls `SdbReleaseDatabase(hsdb)` when `hsdb != NULL`.
//!    - `SdbShowApphelpFromQuery` (ord #231, RVA `0x30ed0`, 5-arg Win64):
//!      clears `*pbBlock = FALSE`, reads `trAppHelp` at `pQueryResult + 0xA4`,
//!      returns `TRUE` immediately if `trAppHelp == 0`, resolves
//!      `SdbTagRefToTagID(hSDB, trAppHelp, &pdb, &tiExe)` (returning `FALSE` on
//!      failure), and delegates to
//!      `SdbpShowApphelpDialog(pszExeName, pdb, tiExe, bShowUI, pbBlock)`.
//!    - `SdbpShowApphelpDialog` (RVA `0x48034`):
//!      clears `*pbBlock = FALSE`, gathers `0x88`-byte details via
//!      `SdbpApphelpExeInfo` (`0x47084`), sets `*pbBlock = (severity == 2)`
//!      unless `PEB.BitField (+0x03) & 0x10` (`IsAppContainer`), skips UI when
//!      `severity == 7` or `bShowUI == 0`, expands
//!      `%systemroot%\system32\pcaui.exe` (`0x208`-byte buffer via
//!      `RtlExpandEnvironmentStrings_U`), escapes `"` as `\"` via
//!      `SdbpEscapeQuoteInMsg` (`0x474dc`), formats
//!      `"%s" -g %s -x %s -a "%s" -v "%s" -s "%s" -n %d -f %d -k %d` plus
//!      optional `-p "%s"` (`0x6033`), `-e "%s"` (`pszExeName`), and `-u "%s"`
//!      (`TAG_LINK_URL`), spawns the guest `pcaui.exe` with `CreateProcessW`
//!      (`CREATE_DEFAULT_ERROR_MODE = 0x02000000`) unless `IsAppContainer`,
//!      closes both child handles, and returns `TRUE`.
//!    - `SdbpApphelpExeInfo` (`0x47084`), `SdbpReadApphelpDisplayCustom`
//!      (`0x47c0c`), `SdbpReadApphelpDisplayResources` (`0x47de4`),
//!      `SdbpConvertResourcesToStrings` (`0x473c4`), `SdbpGetRCIDStringCopy`
//!      (`0x47a34`), template helper (`0x475d4`: `<APP>`, `<VENDOR>`,
//!      `<PARAMETER1>`), `SdbCloseApphelpDetailsDataEx` (`0x44f10`), and
//!      `g_dwApphelpExitCode` (`0x833e8` from `TAG_EXITCODE 0x405C`).
//! 2. Corroborated against **Windows 10 1809 x64 `10.0.17763.292`** (MSDL
//!    `107F04298c000`, `SdbShowApphelpDialog` ord #226 `0x30ec0`,
//!    `SdbShowApphelpFromQuery` ord #227 `0x10fd0`, `SdbpShowApphelpDialog`
//!    `0x322ec`), **Windows 10 1507 x64 `10.0.10240.17113`** (MSDL
//!    `57CF937B78000`, ord #222 `0x2cbd0`, ord #223 `0x3a80`), and **Windows 7
//!    SP1 x86 `6.1.7601.17514`** (`_SdbShowApphelpDialog@16`,
//!    `_SdbShowApphelpFromQuery@20`, `_SdbpShowApphelpDialog@20`).

use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};

use super::*;
use crate::com::guid;
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::kernel32::module::FreeLibrary;
use crate::kernel32::process::CreateProcessW;
use crate::kernel32::threads::CloseHandle;
use crate::ntdll::{RtlExpandEnvironmentStrings_U, STATUS_SUCCESS, UNICODE_STRING};
use crate::teb;

/// Win64 `APPHELP_INFO` size (`0x58` bytes, verified in `ApphelpCheckMsiPackage`
/// `0x3acfa` and `ApphelpGetNTVDMInfo` `0x3b45f`).
const APPHELP_INFO_SIZE: usize = 0x58;
const APPHELP_INFO_OFF_EXE_NAME: usize = 0x08;
const APPHELP_INFO_OFF_TI_EXE: usize = 0x20;
const APPHELP_INFO_OFF_GUID_DB: usize = 0x24;

/// Win64 `SDBQUERYRESULT` size (`0x1C8` = 456 bytes) and `trAppHelp` offset (`+0xA4`).
const SDBQUERYRESULT_SIZE: usize = 0x1C8;
const SDBQUERYRESULT_OFF_TR_APPHELP: usize = 0xA4;

const SDB_APPHELP_SEVERITY_HARDBLOCK: u32 = 2;
const SDB_APPHELP_SEVERITY_NOBLOCK_NOUI: u32 = 7;

/// Custom-database `-n` notification code (`0x3EC` = 1004 in Win11 24H2 `0x482b1`).
const PCAUI_NOTIFY_CUSTOM: u32 = 0x03EC;

const CREATE_DEFAULT_ERROR_MODE: u32 = 0x0200_0000;
const STARTUPINFOW_SIZE: usize = 0x68;
const PROCESS_INFORMATION_SIZE: usize = 24;

const PEB_BITFIELD_OFFSET: usize = 0x03;
const PEB_BITFIELD_IS_APP_CONTAINER: u8 = 0x10;

/// Additional SDB tags read by `SdbpApphelpExeInfo` (`0x47084`) and
/// `SdbpReadApphelpDisplayResources` (`0x47de4`).
const TAG_APP_ID: u16 = 0x9011;
const TAG_APP_NAME_RC_ID: u16 = 0x4024;
const TAG_VENDOR_NAME_RC_ID: u16 = 0x4025;
const TAG_SUMMARY_MSG_RC_ID: u16 = 0x4026;
const TAG_PARAMETER1_RC_ID: u16 = 0x4029;
const TAG_FW_LINK_ID: u16 = 0x4056;
const TAG_KB_ARTICLE_ID: u16 = 0x4057;
const TAG_EXITCODE: u16 = 0x405C;
const TAG_APPHELP_PACKAGE: u16 = 0x6033;

/// Standard database GUIDs checked in `SdbpApphelpExeInfo` (`0x470be..0x47154`)
/// and `SdbpShowApphelpDialog` (`0x480f8`, `0x48296`).
const GUID_SYSMAIN_SDB: Guid = guid("11111111-1111-1111-1111-111111111111");
const GUID_SYSMERGE_SDB: Guid = guid("dfc40035-55cf-45cf-a141-de121277558f");
const GUID_DRVMAIN_SDB: Guid = guid("f9ab2228-3312-4a73-b6f9-936d70e112ef");
const GUID_MSIMAIN_SDB: Guid = guid("d8ff6d16-6a3a-468a-8b44-01714ddc49ea");
const GUID_MSIMERGE_SDB: Guid = guid("f66fc057-75ec-4557-b80c-ce8bd6a57236");
const GUID_PATCH_SDB: Guid = guid("22221111-1111-1111-1111-111111111111");

/// Strict length bounds for guest strings and `CreateProcessW` arguments.
const MAX_EXE_NAME_WCHARS: usize = 32768;
const MAX_DISPLAY_WCHARS: usize = 16384;
const MAX_PCAUI_PATH_WCHARS: usize = 260;
const MAX_CMDLINE_WCHARS: usize = 32767;

const PCAUI_TEMPLATE: &str = r"%systemroot%\system32\pcaui.exe";

/// Process-local `g_dwApphelpExitCode` (`apphelp.dll` `0x833e8`), updated by
/// `SdbpApphelpExeInfo` (`0x47398`) from `TAG_EXITCODE` (`0x405C`).
static LAST_APPHELP_EXIT_CODE: AtomicU32 = AtomicU32::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ApphelpExeDetails {
    guid_db: Guid,
    guid_exe_id: Guid,
    severity: u32,
    html_help_id: u32,
    app_name: Option<String>,
    vendor: Option<String>,
    summary: Option<String>,
    exe_path: Option<String>,
    link_url: Option<String>,
    fw_link_id: u32,
    kb_article_id: u32,
    package_name: Option<String>,
    db_type: u32,
}

fn format_guid_upper(g: Guid) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.d1,
        g.d2,
        g.d3,
        g.d4[0],
        g.d4[1],
        g.d4[2],
        g.d4[3],
        g.d4[4],
        g.d4[5],
        g.d4[6],
        g.d4[7]
    )
}

/// Mirrors `SdbpEscapeQuoteInMsg` (`0x474dc`): prefixes every `"` (`0x0022`)
/// with `\` (`0x005C`), leaving all other characters untouched.
fn escape_quotes(input: &str) -> String {
    if !input.contains('"') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        if ch == '"' {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Non-overlapping exact string replacement matching `AslStringReplace`
/// (`0x3deb8`) used by `0x475d4` for `<APP>`, `<VENDOR>`, `<PARAMETER1>`.
/// Empty/absent replacement leaves `src` unchanged.
fn replace_token(src: &str, token: &str, replacement: Option<&str>) -> Option<String> {
    let Some(rep) = replacement.filter(|r| !r.is_empty()) else {
        return Some(src.to_owned());
    };
    if token.is_empty() || !src.contains(token) {
        return Some(src.to_owned());
    }
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(idx) = rest.find(token) {
        out.push_str(&rest[..idx]);
        out.push_str(rep);
        if out.len() > 3 * MAX_DISPLAY_WCHARS {
            return None;
        }
        rest = &rest[idx + token.len()..];
    }
    out.push_str(rest);
    if out.encode_utf16().count() > MAX_DISPLAY_WCHARS {
        return None;
    }
    Some(out)
}

fn classify_db_type(guid_db: Guid) -> u32 {
    if guid_db == GUID_SYSMAIN_SDB || guid_db == GUID_SYSMERGE_SDB {
        SDB_DATABASE_MAIN_SHIM
    } else if guid_db == GUID_DRVMAIN_SDB {
        SDB_DATABASE_MAIN_DRIVERS
    } else if guid_db == GUID_MSIMAIN_SDB || guid_db == GUID_MSIMERGE_SDB {
        SDB_DATABASE_MAIN_MSI
    } else {
        0
    }
}

unsafe fn is_app_container() -> bool {
    let peb = teb::peb();
    if peb.is_null() {
        return false;
    }
    (peb.add(PEB_BITFIELD_OFFSET).read_unaligned() & PEB_BITFIELD_IS_APP_CONTAINER) != 0
}

fn read_pdb_string(pdb: HANDLE, tag_id: u32) -> Option<String> {
    if pdb.is_null() || tag_id == TAGID_NULL {
        return None;
    }
    let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let db = state.pdbs.get(&(pdb as usize))?;
    let text = db.read_string(tag_id)?;
    (text.encode_utf16().count() <= MAX_DISPLAY_WCHARS).then_some(text)
}

unsafe fn read_pdb_guid_tag(pdb: HANDLE, tag_id: u32) -> Option<Guid> {
    let mut raw = [0u8; 16];
    if SdbReadBinaryTag(pdb, tag_id, raw.as_mut_ptr(), 16) == FALSE {
        return None;
    }
    Some(ptr::read_unaligned(raw.as_ptr().cast::<Guid>()))
}

unsafe fn load_rc_string(h_res: HMODULE, rc_id: u32) -> Option<String> {
    if h_res.is_null() || rc_id == 0 {
        return None;
    }
    let mut raw_ptr: *const u16 = ptr::null();
    let len = SdbLoadString(
        h_res,
        rc_id,
        (&mut raw_ptr as *mut *const u16).cast::<u16>(),
        0,
    );
    if len <= 0 || raw_ptr.is_null() {
        return None;
    }
    let count = (len as usize).min(MAX_DISPLAY_WCHARS);
    let byte_len = count.checked_mul(2)?;
    if inaccessible(raw_ptr as usize, byte_len, false).is_some() {
        return None;
    }
    let mut units = Vec::with_capacity(count);
    for i in 0..count {
        units.push(raw_ptr.add(i).read_unaligned());
    }
    Some(String::from_utf16_lossy(&units))
}

/// Mirrors `SdbpReadApphelpDisplayCustom` (`0x47c0c`).
unsafe fn read_apphelp_display_custom(
    pdb: HANDLE,
    ti_exe: u32,
    html_help_id: u32,
    details: &mut ApphelpExeDetails,
) -> bool {
    let mut find_info = [0u8; 40];
    let ti_details = SdbFindFirstDWORDIndexedTag(
        pdb,
        TAG_APPHELP,
        TAG_HTMLHELPID,
        html_help_id,
        find_info.as_mut_ptr(),
    );
    if ti_details == TAGID_NULL {
        return false;
    }

    let ti_link = SdbFindFirstTag(pdb, ti_details, TAG_LINK);
    if ti_link != TAGID_NULL {
        let ti_url = SdbFindFirstTag(pdb, ti_link, TAG_LINK_URL);
        if ti_url != TAGID_NULL {
            details.link_url = read_pdb_string(pdb, ti_url);
        }
    }

    let ti_title = SdbFindFirstTag(pdb, ti_details, TAG_APPHELP_TITLE);
    if ti_title != TAGID_NULL {
        details.app_name = read_pdb_string(pdb, ti_title);
    }
    if details.app_name.is_none() {
        let ti_app_name = SdbFindFirstTag(pdb, ti_exe, TAG_APP_NAME);
        if ti_app_name != TAGID_NULL {
            details.app_name = read_pdb_string(pdb, ti_app_name);
        }
    }

    let ti_vendor = SdbFindFirstTag(pdb, ti_exe, TAG_VENDOR);
    if ti_vendor != TAGID_NULL {
        details.vendor = read_pdb_string(pdb, ti_vendor);
    }
    if details.vendor.is_none() {
        let ti_contact = SdbFindFirstTag(pdb, ti_details, TAG_APPHELP_CONTACT);
        if ti_contact != TAGID_NULL {
            details.vendor = read_pdb_string(pdb, ti_contact);
        }
    }

    let ti_summary = SdbFindFirstTag(pdb, ti_details, TAG_APPHELP_DETAILS);
    if ti_summary != TAGID_NULL {
        details.summary = read_pdb_string(pdb, ti_summary);
    }

    true
}

/// Mirrors `SdbpReadApphelpDisplayResources` (`0x47de4`) +
/// `SdbpConvertResourcesToStrings` (`0x473c4`) + `0x475d4`.
unsafe fn read_apphelp_display_resources(
    pdb: HANDLE,
    ti_exe: u32,
    ti_apphelp: u32,
    details: &mut ApphelpExeDetails,
) -> bool {
    let h_res = SdbOpenApphelpResourceFile(ptr::null());
    if h_res.is_null() {
        return false;
    }

    let read_opt_dw = |tag: u16| -> u32 {
        let ti = SdbFindFirstTag(pdb, ti_apphelp, tag);
        if ti != TAGID_NULL {
            SdbReadDWORDTag(pdb, ti, 0)
        } else {
            0
        }
    };

    let rc_app = read_opt_dw(TAG_APP_NAME_RC_ID);
    let rc_vendor = read_opt_dw(TAG_VENDOR_NAME_RC_ID);
    let rc_summary = read_opt_dw(TAG_SUMMARY_MSG_RC_ID);
    let rc_param1 = read_opt_dw(TAG_PARAMETER1_RC_ID);

    details.app_name = load_rc_string(h_res, rc_app);
    details.vendor = load_rc_string(h_res, rc_vendor);
    let summary_tpl = load_rc_string(h_res, rc_summary);
    let param1 = load_rc_string(h_res, rc_param1);

    if details.app_name.is_none() {
        let ti_app = SdbFindFirstTag(pdb, ti_exe, TAG_APP_NAME);
        if ti_app != TAGID_NULL {
            details.app_name = read_pdb_string(pdb, ti_app);
        }
    }
    if details.vendor.is_none() {
        let ti_vendor = SdbFindFirstTag(pdb, ti_exe, TAG_VENDOR);
        if ti_vendor != TAGID_NULL {
            details.vendor = read_pdb_string(pdb, ti_vendor);
        }
    }
    if let Some(tpl) = summary_tpl {
        let formatted = replace_token(&tpl, "<APP>", details.app_name.as_deref())
            .and_then(|s| replace_token(&s, "<VENDOR>", details.vendor.as_deref()))
            .and_then(|s| replace_token(&s, "<PARAMETER1>", param1.as_deref()))
            .unwrap_or(tpl);
        details.summary = Some(formatted);
    }

    let _ = FreeLibrary(h_res);
    true
}

/// Mirrors `SdbpApphelpExeInfo` (`0x47084`).
pub(super) unsafe fn read_apphelp_exe_info(
    exe_name: Option<String>,
    pdb: HANDLE,
    ti_exe: u32,
) -> Option<ApphelpExeDetails> {
    if pdb.is_null() {
        return None;
    }
    {
        let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        if !state.pdbs.contains_key(&(pdb as usize)) {
            return None;
        }
    }

    let mut guid_db = Guid::ZERO;
    let _ = SdbGetDatabaseID(pdb, &mut guid_db);
    let db_type = classify_db_type(guid_db);

    let ti_apphelp = SdbFindFirstTag(pdb, ti_exe, TAG_APPHELP);
    if ti_apphelp == TAGID_NULL {
        return None;
    }

    let mut details = ApphelpExeDetails {
        guid_db,
        guid_exe_id: Guid::ZERO,
        severity: 0,
        html_help_id: 0,
        app_name: None,
        vendor: None,
        summary: None,
        exe_path: exe_name,
        link_url: None,
        fw_link_id: 0,
        kb_article_id: 0,
        package_name: None,
        db_type,
    };

    if (details.db_type & 0x0004_0000) != 0 {
        details.severity = 1;
    } else {
        let ti_sev = SdbFindFirstTag(pdb, ti_apphelp, TAG_PROBLEMSEVERITY);
        if ti_sev != TAGID_NULL {
            details.severity = SdbReadDWORDTag(pdb, ti_sev, 0);
        }
    }

    let ti_exe_id = SdbFindFirstTag(pdb, ti_exe, TAG_EXE_ID);
    if ti_exe_id == TAGID_NULL {
        log::debug!("SdbpApphelpExeInfo: Error trying to find TAG_EXE_ID");
        return None;
    }
    details.guid_exe_id = read_pdb_guid_tag(pdb, ti_exe_id)?;

    let ti_app_id = SdbFindFirstTag(pdb, ti_exe, TAG_APP_ID);
    if ti_app_id != TAGID_NULL {
        let _ = read_pdb_guid_tag(pdb, ti_app_id)?;
    }

    let ti_html = SdbFindFirstTag(pdb, ti_apphelp, TAG_HTMLHELPID);
    if ti_html != TAGID_NULL {
        details.html_help_id = SdbReadDWORDTag(pdb, ti_html, 0);
    }

    let ti_fw = SdbFindFirstTag(pdb, ti_apphelp, TAG_FW_LINK_ID);
    if ti_fw != TAGID_NULL {
        details.fw_link_id = SdbReadDWORDTag(pdb, ti_fw, 0);
    }

    let ti_kb = SdbFindFirstTag(pdb, ti_apphelp, TAG_KB_ARTICLE_ID);
    if ti_kb != TAGID_NULL {
        details.kb_article_id = SdbReadDWORDTag(pdb, ti_kb, 0);
    }

    let ti_pkg = SdbFindFirstTag(pdb, ti_apphelp, TAG_APPHELP_PACKAGE);
    if ti_pkg != TAGID_NULL {
        details.package_name = read_pdb_string(pdb, ti_pkg);
    }

    if (details.db_type as i32) >= 0 {
        if !read_apphelp_display_custom(pdb, ti_exe, details.html_help_id, &mut details) {
            log::debug!(
                "SdbpApphelpExeInfo: Error trying to read Apphelp Display info from custom DB"
            );
        }
    } else if !read_apphelp_display_resources(pdb, ti_exe, ti_apphelp, &mut details) {
        log::debug!("SdbpApphelpExeInfo: Error trying to read Apphelp Display resources");
    }

    let exit_code = {
        let ti_exit = SdbFindFirstTag(pdb, ti_apphelp, TAG_EXITCODE);
        if ti_exit != TAGID_NULL {
            SdbReadDWORDTag(pdb, ti_exit, 0)
        } else {
            0
        }
    };
    LAST_APPHELP_EXIT_CODE.store(exit_code, Ordering::Relaxed);

    Some(details)
}

unsafe fn expand_pcaui_path() -> Option<String> {
    let mut src_units = to_wide_z(PCAUI_TEMPLATE);
    let src_bytes = ((src_units.len() - 1) * 2) as u16;
    let src_us = UNICODE_STRING {
        len: src_bytes,
        max: (src_units.len() * 2) as u16,
        buf: src_units.as_mut_ptr(),
    };
    let mut dst_buf = [0u16; MAX_PCAUI_PATH_WCHARS];
    let mut dst_us = UNICODE_STRING {
        len: 0,
        max: (dst_buf.len() * 2) as u16,
        buf: dst_buf.as_mut_ptr(),
    };
    let mut returned = 0u32;
    let status = RtlExpandEnvironmentStrings_U(ptr::null(), &src_us, &mut dst_us, &mut returned);
    if status != STATUS_SUCCESS {
        return None;
    }
    let wchars = (dst_us.len as usize) / 2;
    if wchars == 0 || wchars >= dst_buf.len() {
        return None;
    }
    Some(String::from_utf16_lossy(&dst_buf[..wchars]))
}

/// Computes the `-n` notification code and formats the exact `pcaui.exe`
/// command line built by `SdbpShowApphelpDialog` (`0x4826c..0x483df`).
fn format_pcaui_cmdline(pcaui_path: &str, details: &ApphelpExeDetails) -> Option<String> {
    let mut notify_type = match details.severity {
        1 => 1u32,
        2 => 2u32,
        4 => 4u32,
        _ => 1u32,
    };
    if (details.db_type & 0x8000_0000) == 0 && details.guid_db != GUID_PATCH_SDB {
        notify_type = PCAUI_NOTIFY_CUSTOM;
    }

    let escaped_pcaui = escape_quotes(pcaui_path);
    let guid_db_str = format_guid_upper(details.guid_db);
    let guid_exe_str = format_guid_upper(details.guid_exe_id);
    let app_str = details.app_name.as_deref().map(escape_quotes).unwrap_or_default();
    let vendor_str = details.vendor.as_deref().map(escape_quotes).unwrap_or_default();
    let summary_str = details.summary.as_deref().map(escape_quotes).unwrap_or_default();

    let mut cmdline = format!(
        "\"{escaped_pcaui}\" -g {guid_db_str} -x {guid_exe_str} -a \"{app_str}\" -v \"{vendor_str}\" -s \"{summary_str}\" -n {} -f {} -k {}",
        notify_type as i32,
        details.fw_link_id as i32,
        details.kb_article_id as i32,
    );

    if let Some(pkg) = details.package_name.as_deref() {
        let esc = escape_quotes(pkg);
        cmdline.push_str(&format!(" -p \"{esc}\""));
    }
    if let Some(exe) = details.exe_path.as_deref() {
        let esc = escape_quotes(exe);
        cmdline.push_str(&format!(" -e \"{esc}\""));
    }
    if let Some(url) = details.link_url.as_deref() {
        let esc = escape_quotes(url);
        cmdline.push_str(&format!(" -u \"{esc}\""));
    }

    (cmdline.encode_utf16().count() < MAX_CMDLINE_WCHARS).then_some(cmdline)
}

/// Mirrors `SdbpShowApphelpDialog` (`0x48034`).
unsafe fn show_apphelp_dialog_inner(
    exe_name: Option<String>,
    pdb: HANDLE,
    ti_exe: u32,
    show_ui: BOOL,
    pb_block: *mut BOOL,
) -> BOOL {
    pb_block.write_unaligned(FALSE);

    let Some(details) = read_apphelp_exe_info(exe_name, pdb, ti_exe) else {
        return TRUE;
    };

    let app_container = is_app_container();
    if !app_container {
        let block = BOOL::from(details.severity == SDB_APPHELP_SEVERITY_HARDBLOCK);
        pb_block.write_unaligned(block);
    }

    if app_container || details.severity == SDB_APPHELP_SEVERITY_NOBLOCK_NOUI || show_ui == FALSE {
        return TRUE;
    }

    let Some(pcaui_path) = expand_pcaui_path() else {
        return TRUE;
    };
    // The process environment is guest-writable. Only allow the guest's
    // system helper and keep the checked image open through the launch.
    let expected = format!(r"{}\pcaui.exe", crate::kernel32::sysinfo::SYSTEM_DIR);
    if !pcaui_path.eq_ignore_ascii_case(&expected) {
        return TRUE;
    }
    let Ok((pcaui_path, _image)) = crate::misc::shell32::validate_guest_exe_candidate(&expected) else {
        return TRUE;
    };
    let Some(cmdline) = format_pcaui_cmdline(&pcaui_path, &details) else {
        return TRUE;
    };

    let app_w = to_wide_z(&pcaui_path);
    let mut cmd_w = to_wide_z(&cmdline);
    let mut si = [0u8; STARTUPINFOW_SIZE];
    si[0..4].copy_from_slice(&(STARTUPINFOW_SIZE as u32).to_le_bytes());
    let mut pi = [0u8; PROCESS_INFORMATION_SIZE];

    let launched = CreateProcessW(
        app_w.as_ptr(),
        cmd_w.as_mut_ptr(),
        ptr::null_mut(),
        ptr::null_mut(),
        FALSE,
        CREATE_DEFAULT_ERROR_MODE,
        ptr::null_mut(),
        ptr::null_mut(),
        si.as_mut_ptr().cast(),
        pi.as_mut_ptr().cast(),
    );

    if launched != FALSE {
        let h_proc = ptr::read_unaligned(pi.as_ptr().cast::<HANDLE>());
        let h_thread = ptr::read_unaligned(pi.as_ptr().add(8).cast::<HANDLE>());
        if !h_proc.is_null() {
            let _ = CloseHandle(h_proc);
        }
        if !h_thread.is_null() {
            let _ = CloseHandle(h_thread);
        }
    } else {
        log::debug!("SdbpShowApphelpDialog: Failed to launch apphelp process");
    }

    TRUE
}

/// Shows the AppHelp dialog for an `APPHELP_INFO` descriptor by opening its
/// SDB from `guidDB`, computing `*pbBlock`, and launching the guest
/// `%systemroot%\system32\pcaui.exe` UI process (`apphelp.dll` ord #230,
/// RVA `0x46b40`).
pub unsafe extern "win64" fn SdbShowApphelpDialog(
    apphelp_info: *const u8,
    image_type: u16,
    ph_process: *mut HANDLE,
    pb_block: *mut BOOL,
) -> BOOL {
    if apphelp_info.is_null()
        || pb_block.is_null()
        || inaccessible(apphelp_info as usize, APPHELP_INFO_SIZE, false).is_some()
        || inaccessible(pb_block as usize, 4, true).is_some()
        || (!ph_process.is_null() && inaccessible(ph_process as usize, 8, true).is_some())
    {
        return FALSE;
    }

    let exe_ptr = ptr::read_unaligned(
        apphelp_info.add(APPHELP_INFO_OFF_EXE_NAME).cast::<LPCWSTR>(),
    );
    let ti_exe = ptr::read_unaligned(apphelp_info.add(APPHELP_INFO_OFF_TI_EXE).cast::<u32>());
    let guid_db = ptr::read_unaligned(apphelp_info.add(APPHELP_INFO_OFF_GUID_DB).cast::<Guid>());

    let exe_name = if exe_ptr.is_null() {
        None
    } else {
        match read_terminated_text(exe_ptr as usize, true, MAX_EXE_NAME_WCHARS) {
            Ok(s) => Some(s),
            Err(_) => return FALSE,
        }
    };

    let mut hsdb: HANDLE = NULL;
    let mut pdb: HANDLE = NULL;
    let mut result = FALSE;

    if SdbOpenDbFromGuid(&guid_db, image_type, &mut hsdb, &mut pdb) != FALSE {
        if !ph_process.is_null() {
            ph_process.write_unaligned(NULL);
        }
        result = show_apphelp_dialog_inner(exe_name, pdb, ti_exe, TRUE, pb_block);
    }

    if !hsdb.is_null() {
        SdbReleaseDatabase(hsdb);
    }

    result
}

/// Shows the AppHelp dialog for an `SDBQUERYRESULT` (`trAppHelp` at `+0xA4`),
/// computing `*pbBlock` and launching guest `%systemroot%\system32\pcaui.exe`
/// when `bShowUI != 0` and severity != 7 (`apphelp.dll` ord #231, RVA
/// `0x30ed0`).
pub unsafe extern "win64" fn SdbShowApphelpFromQuery(
    exe_name_ptr: LPCWSTR,
    hsdb: HANDLE,
    query_result: *const u8,
    show_ui: BOOL,
    pb_block: *mut BOOL,
) -> BOOL {
    if query_result.is_null()
        || pb_block.is_null()
        || inaccessible(query_result as usize, SDBQUERYRESULT_SIZE, false).is_some()
        || inaccessible(pb_block as usize, 4, true).is_some()
    {
        return FALSE;
    }

    pb_block.write_unaligned(FALSE);

    let tr_apphelp =
        ptr::read_unaligned(query_result.add(SDBQUERYRESULT_OFF_TR_APPHELP).cast::<u32>());
    if tr_apphelp == TAGID_NULL {
        return TRUE;
    }

    let exe_name = if exe_name_ptr.is_null() {
        None
    } else {
        match read_terminated_text(exe_name_ptr as usize, true, MAX_EXE_NAME_WCHARS) {
            Ok(s) => Some(s),
            Err(_) => return FALSE,
        }
    };

    let mut pdb: HANDLE = NULL;
    let mut ti_exe: u32 = TAGID_NULL;
    if SdbGetTagIDFromTagRef(hsdb, tr_apphelp, &mut pdb, &mut ti_exe) == FALSE {
        return FALSE;
    }

    if let Some(ref exe) = exe_name {
        log::debug!("SdbShowApphelpFromQuery: Apphelp has entry for app: {exe}");
    }

    show_apphelp_dialog_inner(exe_name, pdb, ti_exe, show_ui, pb_block)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::process::{GetEnvironmentVariableW, SetEnvironmentVariableW};
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU64;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_NOACCESS: u32 = 0x01;
    const GUARD_PAGE_SIZE: usize = 0x4000;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    struct ScopedTempDir(PathBuf);

    impl ScopedTempDir {
        fn new(tag: &str) -> Self {
            let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "apphelp_app196_{tag}_{}_{}",
                std::process::id(),
                n
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for ScopedTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct ScopedEnvVar {
        name_w: Vec<u16>,
        prev: Option<Vec<u16>>,
    }

    impl ScopedEnvVar {
        unsafe fn set(name: &str, value: &str) -> Self {
            let name_w = to_wide_z(name);
            let mut buf = [0u16; 512];
            let got = GetEnvironmentVariableW(name_w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32);
            let prev = if got > 0 && (got as usize) < buf.len() {
                let mut v = buf[..got as usize].to_vec();
                v.push(0);
                Some(v)
            } else {
                None
            };
            let val_w = to_wide_z(value);
            assert_eq!(SetEnvironmentVariableW(name_w.as_ptr(), val_w.as_ptr()), TRUE);
            Self { name_w, prev }
        }
    }

    impl Drop for ScopedEnvVar {
        fn drop(&mut self) {
            unsafe {
                match &self.prev {
                    Some(v) => {
                        let _ = SetEnvironmentVariableW(self.name_w.as_ptr(), v.as_ptr());
                    }
                    None => {
                        let _ = SetEnvironmentVariableW(self.name_w.as_ptr(), ptr::null());
                    }
                }
            }
        }
    }

    struct ScopedPebBitField(u8);

    impl ScopedPebBitField {
        unsafe fn set_app_container() -> Self {
            let peb = teb::peb();
            let orig = peb.add(PEB_BITFIELD_OFFSET).read_unaligned();
            peb.add(PEB_BITFIELD_OFFSET)
                .write_unaligned(orig | PEB_BITFIELD_IS_APP_CONTAINER);
            Self(orig)
        }
    }

    impl Drop for ScopedPebBitField {
        fn drop(&mut self) {
            unsafe {
                teb::peb()
                    .add(PEB_BITFIELD_OFFSET)
                    .write_unaligned(self.0);
            }
        }
    }

    fn guid_bytes(g: Guid) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&g.d1.to_le_bytes());
        out[4..6].copy_from_slice(&g.d2.to_le_bytes());
        out[6..8].copy_from_slice(&g.d3.to_le_bytes());
        out[8..16].copy_from_slice(&g.d4);
        out
    }

    fn push_dw(buf: &mut Vec<u8>, tag: u16, val: u32) {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&val.to_le_bytes());
    }

    fn push_wd(buf: &mut Vec<u8>, tag: u16, val: u16) {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&val.to_le_bytes());
    }

    fn push_bin(buf: &mut Vec<u8>, tag: u16, data: &[u8]) {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
        buf.extend_from_slice(data);
    }

    fn push_list(buf: &mut Vec<u8>, tag: u16, body: &[u8]) -> u32 {
        let off = buf.len() as u32;
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
        buf.extend_from_slice(body);
        off
    }

    fn add_str(st: &mut Vec<u8>, s: &str) -> u32 {
        let rel = (st.len() + 6) as u32;
        let units = to_wide_z(s);
        let byte_len = (units.len() * 2) as u32;
        st.extend_from_slice(&TAG_STRINGTABLE_ITEM.to_le_bytes());
        st.extend_from_slice(&byte_len.to_le_bytes());
        for u in units {
            st.extend_from_slice(&u.to_le_bytes());
        }
        rel
    }

    struct SdbSpec<'a> {
        db_guid: Guid,
        exe_guid: Option<Guid>,
        html_help_id: u32,
        severity: u32,
        fw_link_id: u32,
        kb_article_id: u32,
        exit_code: u32,
        include_apphelp: bool,
        include_details_index: bool,
        exe_app_name: Option<&'a str>,
        exe_vendor: Option<&'a str>,
        title: Option<&'a str>,
        contact: Option<&'a str>,
        details_text: Option<&'a str>,
        link_url: Option<&'a str>,
        link_text: Option<&'a str>,
        package_name: Option<&'a str>,
    }

    /// Builds a valid binary SDB and returns `(bytes, ti_exe)`.
    fn build_test_sdb(spec: &SdbSpec<'_>) -> (Vec<u8>, u32) {
        let mut st = Vec::new();
        let ref_db_name = add_str(&mut st, "App196TestDB");
        let ref_exe_name = add_str(&mut st, "target196.exe");
        let ref_exe_app = spec.exe_app_name.map(|s| add_str(&mut st, s));
        let ref_exe_vendor = spec.exe_vendor.map(|s| add_str(&mut st, s));
        let ref_title = spec.title.map(|s| add_str(&mut st, s));
        let ref_contact = spec.contact.map(|s| add_str(&mut st, s));
        let ref_details = spec.details_text.map(|s| add_str(&mut st, s));
        let ref_url = spec.link_url.map(|s| add_str(&mut st, s));
        let ref_ltext = spec.link_text.map(|s| add_str(&mut st, s));
        let ref_pkg = spec.package_name.map(|s| add_str(&mut st, s));

        let mut exe_body = Vec::new();
        push_dw(&mut exe_body, TAG_NAME, ref_exe_name);
        if let Some(r) = ref_exe_app {
            push_dw(&mut exe_body, TAG_APP_NAME, r);
        }
        if let Some(r) = ref_exe_vendor {
            push_dw(&mut exe_body, TAG_VENDOR, r);
        }
        if let Some(eg) = spec.exe_guid {
            push_bin(&mut exe_body, TAG_EXE_ID, &guid_bytes(eg));
        }
        if spec.include_apphelp {
            let mut ah_ref = Vec::new();
            push_dw(&mut ah_ref, TAG_HTMLHELPID, spec.html_help_id);
            push_dw(&mut ah_ref, TAG_PROBLEMSEVERITY, spec.severity);
            push_dw(&mut ah_ref, TAG_FLAGS, 0x11);
            if spec.fw_link_id != 0 {
                push_dw(&mut ah_ref, TAG_FW_LINK_ID, spec.fw_link_id);
            }
            if spec.kb_article_id != 0 {
                push_dw(&mut ah_ref, TAG_KB_ARTICLE_ID, spec.kb_article_id);
            }
            if spec.exit_code != 0 {
                push_dw(&mut ah_ref, TAG_EXITCODE, spec.exit_code);
            }
            if let Some(r) = ref_pkg {
                push_dw(&mut ah_ref, TAG_APPHELP_PACKAGE, r);
            }
            let _ = push_list(&mut exe_body, TAG_APPHELP, &ah_ref);
        }

        let mut det_body = Vec::new();
        push_dw(&mut det_body, TAG_HTMLHELPID, spec.html_help_id);
        if let Some(r) = ref_title {
            push_dw(&mut det_body, TAG_APPHELP_TITLE, r);
        }
        if let Some(r) = ref_contact {
            push_dw(&mut det_body, TAG_APPHELP_CONTACT, r);
        }
        if let Some(r) = ref_details {
            push_dw(&mut det_body, TAG_APPHELP_DETAILS, r);
        }
        if ref_url.is_some() || ref_ltext.is_some() {
            let mut link_body = Vec::new();
            if let Some(r) = ref_url {
                push_dw(&mut link_body, TAG_LINK_URL, r);
            }
            if let Some(r) = ref_ltext {
                push_dw(&mut link_body, TAG_LINK_TEXT, r);
            }
            let _ = push_list(&mut det_body, TAG_LINK, &link_body);
        }

        let mut db_body = Vec::new();
        push_dw(&mut db_body, TAG_NAME, ref_db_name);
        push_bin(&mut db_body, TAG_DATABASE_ID, &guid_bytes(spec.db_guid));
        let exe_rel_in_db = push_list(&mut db_body, TAG_EXE, &exe_body);
        let det_rel_in_db = push_list(&mut db_body, TAG_APPHELP, &det_body);

        let build_idx = |det_abs: u32| -> Vec<u8> {
            if !spec.include_details_index {
                return Vec::new();
            }
            let mut bits = [0u8; 12];
            bits[0..8].copy_from_slice(&(spec.html_help_id as u64).to_le_bytes());
            bits[8..12].copy_from_slice(&det_abs.to_le_bytes());
            let mut idx_body = Vec::new();
            push_wd(&mut idx_body, TAG_INDEX_TAG, TAG_APPHELP);
            push_wd(&mut idx_body, TAG_INDEX_KEY, TAG_HTMLHELPID);
            push_bin(&mut idx_body, TAG_INDEX_BITS, &bits);
            let mut all_idx = Vec::new();
            let _ = push_list(&mut all_idx, TAG_INDEX, &idx_body);
            let mut out = Vec::new();
            let _ = push_list(&mut out, TAG_INDEXES, &all_idx);
            out
        };

        let idx_len = build_idx(0).len() as u32;
        let db_abs = SDB_HEADER_SIZE as u32 + idx_len;
        let ti_exe = db_abs + 6 + exe_rel_in_db;
        let det_abs = db_abs + 6 + det_rel_in_db;
        let idx_bytes = build_idx(det_abs);

        let mut sdb = Vec::new();
        sdb.extend_from_slice(&2u32.to_le_bytes());
        sdb.extend_from_slice(&1u32.to_le_bytes());
        sdb.extend_from_slice(b"sdbf");
        sdb.extend_from_slice(&idx_bytes);
        let _ = push_list(&mut sdb, TAG_DATABASE, &db_body);
        let _ = push_list(&mut sdb, TAG_STRINGTABLE, &st);
        (sdb, ti_exe)
    }

    #[test]
    fn escape_quotes_and_template_replacement_match_retail() {
        assert_eq!(escape_quotes("plain"), "plain");
        assert_eq!(escape_quotes(r#"Say "Hi" "Now""#), r#"Say \"Hi\" \"Now\""#);
        assert_eq!(escape_quotes(""), "");

        let tpl = "<APP> by <VENDOR>: <PARAMETER1> (<APP>)";
        let s1 = replace_token(tpl, "<APP>", Some("RetroApp")).unwrap();
        let s2 = replace_token(&s1, "<VENDOR>", None).unwrap();
        let s3 = replace_token(&s2, "<PARAMETER1>", Some("Patch 2")).unwrap();
        assert_eq!(s3, "RetroApp by <VENDOR>: Patch 2 (RetroApp)");
    }

    #[test]
    fn custom_and_standard_sdb_details_and_cmdline_formatting() {
        let dir = ScopedTempDir::new("details");
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\app196-det", dir.path());

        let custom_guid = guid("19600001-1111-2222-3333-444455556666");
        let exe_guid = guid("19600002-aaaa-bbbb-cccc-ddddeeeeffff");

        // 1. Custom DB with quotes, fallback vendor -> TAG_APPHELP_CONTACT, optional -p/-e/-u.
        let (custom_bytes, custom_ti) = build_test_sdb(&SdbSpec {
            db_guid: custom_guid,
            exe_guid: Some(exe_guid),
            html_help_id: 777,
            severity: 2,
            fw_link_id: 12345,
            kb_article_id: 987654,
            exit_code: 0x0000_04D2,
            include_apphelp: true,
            include_details_index: true,
            exe_app_name: Some("Fallback App"),
            exe_vendor: None,
            title: Some(r#"Quoted "Title""#),
            contact: Some("Contact Vendor"),
            details_text: Some(r#"Blocked "App" details"#),
            link_url: Some("https://example.invalid/help?q=\"1\""),
            link_text: Some("Learn More"),
            package_name: Some("Pkg\"Alpha\""),
        });
        std::fs::write(dir.path().join("custom.sdb"), &custom_bytes).unwrap();

        // 2. Patch DB (GUID_PATCH_SDB): preserves severity code (-n 4) instead of 1004.
        let (patch_bytes, patch_ti) = build_test_sdb(&SdbSpec {
            db_guid: GUID_PATCH_SDB,
            exe_guid: Some(exe_guid),
            html_help_id: 888,
            severity: 4,
            fw_link_id: 0,
            kb_article_id: 0,
            exit_code: 0,
            include_apphelp: true,
            include_details_index: true,
            exe_app_name: Some("PatchFallback"),
            exe_vendor: Some("PatchVendor"),
            title: None,
            contact: None,
            details_text: Some("Patch warning"),
            link_url: None,
            link_text: None,
            package_name: None,
        });
        std::fs::write(dir.path().join("patch.sdb"), &patch_bytes).unwrap();

        // 3. Driver standard DB (GUID_DRVMAIN_SDB): forces severity = 1 even if tag says 2.
        let (drv_bytes, drv_ti) = build_test_sdb(&SdbSpec {
            db_guid: GUID_DRVMAIN_SDB,
            exe_guid: Some(exe_guid),
            html_help_id: 999,
            severity: 2,
            fw_link_id: 7,
            kb_article_id: 8,
            exit_code: 0x22,
            include_apphelp: true,
            include_details_index: false,
            exe_app_name: Some("DrvApp"),
            exe_vendor: Some("DrvVendor"),
            title: None,
            contact: None,
            details_text: None,
            link_url: None,
            link_text: None,
            package_name: None,
        });
        std::fs::write(dir.path().join("drv.sdb"), &drv_bytes).unwrap();

        unsafe {
            let p_custom = SdbOpenDatabase(to_wide_z(r"Q:\app196-det\custom.sdb").as_ptr(), 0);
            assert!(!p_custom.is_null());
            let det = read_apphelp_exe_info(
                Some(r#"C:\Apps\My "Game"\run.exe"#.to_string()),
                p_custom,
                custom_ti,
            )
            .expect("custom details");
            assert_eq!(det.guid_db, custom_guid);
            assert_eq!(det.guid_exe_id, exe_guid);
            assert_eq!(det.severity, 2);
            assert_eq!(det.db_type, 0);
            assert_eq!(det.app_name.as_deref(), Some(r#"Quoted "Title""#));
            assert_eq!(det.vendor.as_deref(), Some("Contact Vendor"));
            assert_eq!(det.summary.as_deref(), Some(r#"Blocked "App" details"#));
            assert_eq!(
                det.link_url.as_deref(),
                Some("https://example.invalid/help?q=\"1\"")
            );
            assert_eq!(det.package_name.as_deref(), Some("Pkg\"Alpha\""));
            assert_eq!(LAST_APPHELP_EXIT_CODE.load(Ordering::Relaxed), 0x04D2);

            let cmd = format_pcaui_cmdline(r"C:\Win\system32\pcaui.exe", &det).unwrap();
            assert_eq!(
                cmd,
                concat!(
                    r#""C:\Win\system32\pcaui.exe" "#,
                    "-g {19600001-1111-2222-3333-444455556666} ",
                    "-x {19600002-AAAA-BBBB-CCCC-DDDDEEEEFFFF} ",
                    r#"-a "Quoted \"Title\"" -v "Contact Vendor" -s "Blocked \"App\" details" "#,
                    "-n 1004 -f 12345 -k 987654 ",
                    r#"-p "Pkg\"Alpha\"" "#,
                    r#"-e "C:\Apps\My \"Game\"\run.exe" "#,
                    r#"-u "https://example.invalid/help?q=\"1\"""#,
                )
            );
            SdbCloseDatabase(p_custom);

            let p_patch = SdbOpenDatabase(to_wide_z(r"Q:\app196-det\patch.sdb").as_ptr(), 0);
            assert!(!p_patch.is_null());
            let det_p = read_apphelp_exe_info(None, p_patch, patch_ti).expect("patch details");
            assert_eq!(det_p.app_name.as_deref(), Some("PatchFallback"));
            assert_eq!(det_p.vendor.as_deref(), Some("PatchVendor"));
            let cmd_p = format_pcaui_cmdline(r"C:\Win\system32\pcaui.exe", &det_p).unwrap();
            assert!(cmd_p.contains(" -n 4 -f 0 -k 0"));
            assert!(!cmd_p.contains(" -p "));
            assert!(!cmd_p.contains(" -e "));
            assert!(!cmd_p.contains(" -u "));
            SdbCloseDatabase(p_patch);

            let p_drv = SdbOpenDatabase(to_wide_z(r"Q:\app196-det\drv.sdb").as_ptr(), 0);
            assert!(!p_drv.is_null());
            let det_d = read_apphelp_exe_info(None, p_drv, drv_ti).expect("drv details");
            assert_eq!(det_d.db_type, SDB_DATABASE_MAIN_DRIVERS);
            assert_eq!(det_d.severity, 1);
            assert_eq!(LAST_APPHELP_EXIT_CODE.load(Ordering::Relaxed), 0x22);
            let cmd_d = format_pcaui_cmdline(r"C:\Win\system32\pcaui.exe", &det_d).unwrap();
            assert!(cmd_d.contains(" -n 1 -f 7 -k 8"));
            SdbCloseDatabase(p_drv);
        }
    }

    #[test]
    fn sdb_show_apphelp_dialog_and_from_query_positive_negative_and_guard_pages() {
        let dir = ScopedTempDir::new("exports");
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\app196-exp", dir.path());
        // Isolate %SystemRoot% to an empty temp directory so native Rust tests never touch host C:\Windows.
        let _sysroot = unsafe { ScopedEnvVar::set("SystemRoot", r"Q:\app196-exp\empty_win") };

        let db_block_guid = guid("19600101-1111-2222-3333-444455556666");
        let db_allow_guid = guid("19600102-1111-2222-3333-444455556666");
        let db_silent_guid = guid("19600103-1111-2222-3333-444455556666");
        let db_noexeid_guid = guid("19600104-1111-2222-3333-444455556666");
        let exe_guid = guid("19600201-aaaa-bbbb-cccc-ddddeeeeffff");

        let (b_block, ti_block) = build_test_sdb(&SdbSpec {
            db_guid: db_block_guid,
            exe_guid: Some(exe_guid),
            html_help_id: 101,
            severity: 2,
            fw_link_id: 10,
            kb_article_id: 20,
            exit_code: 0x333,
            include_apphelp: true,
            include_details_index: true,
            exe_app_name: Some("BlockApp"),
            exe_vendor: Some("BlockVendor"),
            title: Some("Blocked"),
            contact: None,
            details_text: Some("Hardblock"),
            link_url: Some("https://example.invalid/block"),
            link_text: None,
            package_name: None,
        });
        let (b_allow, ti_allow) = build_test_sdb(&SdbSpec {
            db_guid: db_allow_guid,
            exe_guid: Some(exe_guid),
            html_help_id: 102,
            severity: 1,
            fw_link_id: 0,
            kb_article_id: 0,
            exit_code: 0,
            include_apphelp: true,
            include_details_index: true,
            exe_app_name: Some("AllowApp"),
            exe_vendor: Some("AllowVendor"),
            title: Some("Minor"),
            contact: None,
            details_text: Some("Non-blocking"),
            link_url: None,
            link_text: None,
            package_name: None,
        });
        let (b_silent, ti_silent) = build_test_sdb(&SdbSpec {
            db_guid: db_silent_guid,
            exe_guid: Some(exe_guid),
            html_help_id: 103,
            severity: 7,
            fw_link_id: 0,
            kb_article_id: 0,
            exit_code: 0,
            include_apphelp: true,
            include_details_index: true,
            exe_app_name: Some("SilentApp"),
            exe_vendor: None,
            title: None,
            contact: None,
            details_text: None,
            link_url: None,
            link_text: None,
            package_name: None,
        });
        let (b_noexeid, ti_noexeid) = build_test_sdb(&SdbSpec {
            db_guid: db_noexeid_guid,
            exe_guid: None,
            html_help_id: 104,
            severity: 2,
            fw_link_id: 0,
            kb_article_id: 0,
            exit_code: 0,
            include_apphelp: true,
            include_details_index: false,
            exe_app_name: Some("NoExeId"),
            exe_vendor: None,
            title: None,
            contact: None,
            details_text: None,
            link_url: None,
            link_text: None,
            package_name: None,
        });

        std::fs::write(dir.path().join("block.sdb"), &b_block).unwrap();
        std::fs::write(dir.path().join("allow.sdb"), &b_allow).unwrap();
        std::fs::write(dir.path().join("silent.sdb"), &b_silent).unwrap();
        std::fs::write(dir.path().join("noexeid.sdb"), &b_noexeid).unwrap();

        unsafe {
            let p_block_w = to_wide_z(r"Q:\app196-exp\block.sdb");
            let p_allow_w = to_wide_z(r"Q:\app196-exp\allow.sdb");
            let p_silent_w = to_wide_z(r"Q:\app196-exp\silent.sdb");
            let p_noexeid_w = to_wide_z(r"Q:\app196-exp\noexeid.sdb");
            assert_eq!(SdbRegisterDatabase(p_block_w.as_ptr(), 0), TRUE);
            assert_eq!(SdbRegisterDatabase(p_allow_w.as_ptr(), 0), TRUE);
            assert_eq!(SdbRegisterDatabase(p_silent_w.as_ptr(), 0), TRUE);
            assert_eq!(SdbRegisterDatabase(p_noexeid_w.as_ptr(), 0), TRUE);

            let exe_w = to_wide_z(r"C:\Apps\target196.exe");

            // Unaligned APPHELP_INFO + phProcess + pbBlock: severity 2 hardblock -> *pbBlock = TRUE, *phProcess = NULL.
            let mut info_raw = [0u8; APPHELP_INFO_SIZE + 4];
            let info_ptr = info_raw.as_mut_ptr().add(1);
            ptr::write_unaligned(
                info_ptr.add(APPHELP_INFO_OFF_EXE_NAME).cast::<LPCWSTR>(),
                exe_w.as_ptr(),
            );
            ptr::write_unaligned(info_ptr.add(APPHELP_INFO_OFF_TI_EXE).cast::<u32>(), ti_block);
            ptr::write_unaligned(
                info_ptr.add(APPHELP_INFO_OFF_GUID_DB).cast::<Guid>(),
                db_block_guid,
            );

            let mut proc_raw = [0xAAu8; 12];
            let ph_proc = proc_raw.as_mut_ptr().add(1).cast::<HANDLE>();
            ph_proc.write_unaligned(0x1234usize as HANDLE);
            let mut blk_raw = [0x55u8; 8];
            let pb_block = blk_raw.as_mut_ptr().add(1).cast::<BOOL>();
            pb_block.write_unaligned(0);

            assert_eq!(SdbShowApphelpDialog(info_ptr, 0, ph_proc, pb_block), TRUE);
            assert_eq!(ph_proc.read_unaligned(), NULL);
            assert_eq!(pb_block.read_unaligned(), TRUE);
            assert_eq!(LAST_APPHELP_EXIT_CODE.load(Ordering::Relaxed), 0x333);

            // Severity 1 (allow) + NULL phProcess + NULL pszExeName -> *pbBlock = FALSE.
            ptr::write_unaligned(
                info_ptr.add(APPHELP_INFO_OFF_EXE_NAME).cast::<LPCWSTR>(),
                ptr::null(),
            );
            ptr::write_unaligned(info_ptr.add(APPHELP_INFO_OFF_TI_EXE).cast::<u32>(), ti_allow);
            ptr::write_unaligned(
                info_ptr.add(APPHELP_INFO_OFF_GUID_DB).cast::<Guid>(),
                db_allow_guid,
            );
            pb_block.write_unaligned(TRUE);
            assert_eq!(SdbShowApphelpDialog(info_ptr, 0x8664, ptr::null_mut(), pb_block), TRUE);
            assert_eq!(pb_block.read_unaligned(), FALSE);

            // Severity 7 (silent / no UI) -> returns TRUE, *pbBlock = FALSE.
            ptr::write_unaligned(info_ptr.add(APPHELP_INFO_OFF_TI_EXE).cast::<u32>(), ti_silent);
            ptr::write_unaligned(
                info_ptr.add(APPHELP_INFO_OFF_GUID_DB).cast::<Guid>(),
                db_silent_guid,
            );
            pb_block.write_unaligned(TRUE);
            assert_eq!(SdbShowApphelpDialog(info_ptr, 0, ptr::null_mut(), pb_block), TRUE);
            assert_eq!(pb_block.read_unaligned(), FALSE);

            // Missing TAG_EXE_ID -> SdbpApphelpExeInfo fails, SdbpShowApphelpDialog clears *pbBlock and returns TRUE.
            ptr::write_unaligned(
                info_ptr.add(APPHELP_INFO_OFF_TI_EXE).cast::<u32>(),
                ti_noexeid,
            );
            ptr::write_unaligned(
                info_ptr.add(APPHELP_INFO_OFF_GUID_DB).cast::<Guid>(),
                db_noexeid_guid,
            );
            pb_block.write_unaligned(TRUE);
            assert_eq!(SdbShowApphelpDialog(info_ptr, 0, ptr::null_mut(), pb_block), TRUE);
            assert_eq!(pb_block.read_unaligned(), FALSE);

            // AppContainer bit in PEB (+0x03 & 0x10) suppresses *pbBlock even for severity 2.
            ptr::write_unaligned(info_ptr.add(APPHELP_INFO_OFF_TI_EXE).cast::<u32>(), ti_block);
            ptr::write_unaligned(
                info_ptr.add(APPHELP_INFO_OFF_GUID_DB).cast::<Guid>(),
                db_block_guid,
            );
            {
                let _ac = ScopedPebBitField::set_app_container();
                pb_block.write_unaligned(TRUE);
                assert_eq!(SdbShowApphelpDialog(info_ptr, 0, ptr::null_mut(), pb_block), TRUE);
                assert_eq!(pb_block.read_unaligned(), FALSE);
            }

            // Unregistered GUID -> returns FALSE and leaves *phProcess untouched.
            let unknown_guid = guid("1960ffff-1111-2222-3333-444455556666");
            ptr::write_unaligned(
                info_ptr.add(APPHELP_INFO_OFF_GUID_DB).cast::<Guid>(),
                unknown_guid,
            );
            ph_proc.write_unaligned(0xBEEFusize as HANDLE);
            assert_eq!(SdbShowApphelpDialog(info_ptr, 0, ph_proc, pb_block), FALSE);
            assert_eq!(ph_proc.read_unaligned(), 0xBEEFusize as HANDLE);

            // SdbShowApphelpFromQuery: trAppHelp == 0 -> TRUE, *pbBlock = FALSE even with hsdb = NULL.
            let mut qr_raw = [0u8; SDBQUERYRESULT_SIZE + 4];
            let qr_ptr = qr_raw.as_mut_ptr().add(1);
            pb_block.write_unaligned(TRUE);
            assert_eq!(
                SdbShowApphelpFromQuery(ptr::null(), NULL, qr_ptr, FALSE, pb_block),
                TRUE
            );
            assert_eq!(pb_block.read_unaligned(), FALSE);

            // SdbShowApphelpFromQuery with live HSDB + local PDB + TAGREF.
            let hsdb = SdbInitDatabaseEx(0x4, ptr::null(), 0);
            assert!(!hsdb.is_null());
            assert_eq!(SdbOpenLocalDatabase(hsdb, p_block_w.as_ptr()), TRUE);
            let local_pdb = SdbGetLocalPDB(hsdb);
            assert!(!local_pdb.is_null());
            let mut tr_block: u32 = 0;
            assert_eq!(SdbTagIDToTagRef(hsdb, local_pdb, ti_block, &mut tr_block), TRUE);
            assert_ne!(tr_block, 0);

            ptr::write_unaligned(
                qr_ptr.add(SDBQUERYRESULT_OFF_TR_APPHELP).cast::<u32>(),
                tr_block,
            );
            pb_block.write_unaligned(FALSE);
            assert_eq!(
                SdbShowApphelpFromQuery(exe_w.as_ptr(), hsdb, qr_ptr, FALSE, pb_block),
                TRUE
            );
            assert_eq!(pb_block.read_unaligned(), TRUE);

            // Invalid TAGREF -> FALSE, *pbBlock = FALSE.
            ptr::write_unaligned(
                qr_ptr.add(SDBQUERYRESULT_OFF_TR_APPHELP).cast::<u32>(),
                0x1FFF_FFFC,
            );
            pb_block.write_unaligned(TRUE);
            assert_eq!(
                SdbShowApphelpFromQuery(exe_w.as_ptr(), hsdb, qr_ptr, TRUE, pb_block),
                FALSE
            );
            assert_eq!(pb_block.read_unaligned(), FALSE);

            // Guard-page (0x4000) straddling and NULL pointer checks.
            let guard_base = VirtualAlloc(
                ptr::null_mut(),
                GUARD_PAGE_SIZE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!guard_base.is_null());
            // Fill the tail of the accessible page with non-NUL UTF-16 code units so
            // wide-string scans genuinely cross into the PAGE_NOACCESS guard page.
            for i in 0..8usize {
                guard_base
                    .add(GUARD_PAGE_SIZE - 16 + i * 2)
                    .cast::<u16>()
                    .write_unaligned(b'A' as u16);
            }
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    guard_base.add(GUARD_PAGE_SIZE).cast(),
                    GUARD_PAGE_SIZE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                TRUE
            );

            assert_eq!(SdbShowApphelpDialog(ptr::null(), 0, ptr::null_mut(), pb_block), FALSE);
            assert_eq!(SdbShowApphelpDialog(info_ptr, 0, ptr::null_mut(), ptr::null_mut()), FALSE);
            assert_eq!(
                SdbShowApphelpDialog(
                    guard_base.add(GUARD_PAGE_SIZE - 16),
                    0,
                    ptr::null_mut(),
                    pb_block
                ),
                FALSE
            );
            assert_eq!(
                SdbShowApphelpDialog(
                    info_ptr,
                    0,
                    guard_base.add(GUARD_PAGE_SIZE - 4).cast(),
                    pb_block
                ),
                FALSE
            );
            assert_eq!(
                SdbShowApphelpDialog(
                    info_ptr,
                    0,
                    ptr::null_mut(),
                    guard_base.add(GUARD_PAGE_SIZE - 2).cast()
                ),
                FALSE
            );
            // Straddling pszExeName inside valid APPHELP_INFO.
            ptr::write_unaligned(
                info_ptr.add(APPHELP_INFO_OFF_EXE_NAME).cast::<LPCWSTR>(),
                guard_base.add(GUARD_PAGE_SIZE - 4).cast::<u16>(),
            );
            ptr::write_unaligned(
                info_ptr.add(APPHELP_INFO_OFF_GUID_DB).cast::<Guid>(),
                db_block_guid,
            );
            assert_eq!(SdbShowApphelpDialog(info_ptr, 0, ptr::null_mut(), pb_block), FALSE);

            assert_eq!(SdbShowApphelpFromQuery(ptr::null(), hsdb, ptr::null(), FALSE, pb_block), FALSE);
            assert_eq!(SdbShowApphelpFromQuery(ptr::null(), hsdb, qr_ptr, FALSE, ptr::null_mut()), FALSE);
            assert_eq!(
                SdbShowApphelpFromQuery(
                    ptr::null(),
                    hsdb,
                    guard_base.add(GUARD_PAGE_SIZE - 0x80),
                    FALSE,
                    pb_block
                ),
                FALSE
            );
            assert_eq!(
                SdbShowApphelpFromQuery(
                    ptr::null(),
                    hsdb,
                    qr_ptr,
                    FALSE,
                    guard_base.add(GUARD_PAGE_SIZE - 2).cast()
                ),
                FALSE
            );
            ptr::write_unaligned(
                qr_ptr.add(SDBQUERYRESULT_OFF_TR_APPHELP).cast::<u32>(),
                tr_block,
            );
            assert_eq!(
                SdbShowApphelpFromQuery(
                    guard_base.add(GUARD_PAGE_SIZE - 4).cast::<u16>(),
                    hsdb,
                    qr_ptr,
                    FALSE,
                    pb_block
                ),
                FALSE
            );

            assert_eq!(VirtualFree(guard_base.cast(), 0, MEM_RELEASE), TRUE);
            SdbReleaseDatabase(hsdb);

            assert_eq!(SdbUnregisterDatabase(&db_block_guid), TRUE);
            assert_eq!(SdbUnregisterDatabase(&db_allow_guid), TRUE);
            assert_eq!(SdbUnregisterDatabase(&db_silent_guid), TRUE);
            assert_eq!(SdbUnregisterDatabase(&db_noexeid_guid), TRUE);
        }
    }
}
