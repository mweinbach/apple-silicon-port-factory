//! NetAPI32 diagnostic debug output helpers (`NetpDbgPrint`, `NetpHexDump`,
//! `NetpDbgDisplayServerInfo`).
//!
//! Corroborated ABI & layout references:
//! - MinGW-w64 `lib32/netapi32.def` (`NetpDbgDisplayServerInfo@8`,
//!   `NetpDbgPrint@0` [x86 `__cdecl` varargs], `NetpHexDump@8`) and
//!   `lib-common/netapi32.def`
//! - MinGW-w64 public-domain `lmserver.h` (`SERVER_INFO_{100,101,102,402,403,502,503}`)
//! - Wine 12.0-rc2 `dlls/netapi32/netapi32.spec`
//! - Windows NT `netdebug.h` / `netlib` diagnostic output conventions
//!
//! Scope and limits:
//! - Routes formatted output strictly through the runtime's local `debugstr`
//!   sink (`log::info!(target: "debugstr", ...)` / `ntdll::vDbgPrintEx`) with
//!   no host file/network side effects and no debugger traps.
//! - Preserves guest `LastError` across all calls and validates guest memory
//!   readability before reading buffers, structures, or nested `LPWSTR` fields.
//! - `NetpHexDump` caps single-call output at 64 KiB (4096 rows) with an
//!   explicit truncation line so oversized lengths cannot stall or OOM.

use super::{ServerInfo100, ServerInfo101, ServerInfo102};
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, read_terminated_text};
use crate::ntdll::vDbgPrintEx;
use crate::teb;
use crate::types::{BOOL, DWORD, LPVOID, LPWSTR};
use crate::va::{win64_varargs_thunk, VaList};
use std::fmt::Write as _;
use std::mem::{offset_of, size_of, MaybeUninit};

const HEX_ROW_BYTES: usize = 16;
const MAX_HEX_DUMP_BYTES: usize = 64 * 1024;
const MAX_DISPLAY_WCHARS: usize = 512;

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct ServerInfo402 {
    sv402_ulist_mtime: DWORD,
    sv402_glist_mtime: DWORD,
    sv402_alist_mtime: DWORD,
    sv402_alerts: LPWSTR,
    sv402_security: DWORD,
    sv402_numadmin: DWORD,
    sv402_lanmask: DWORD,
    sv402_guestacct: LPWSTR,
    sv402_chdevs: DWORD,
    sv402_chdevq: DWORD,
    sv402_chdevjobs: DWORD,
    sv402_connections: DWORD,
    sv402_shares: DWORD,
    sv402_openfiles: DWORD,
    sv402_sessopens: DWORD,
    sv402_sessvcs: DWORD,
    sv402_sessreqs: DWORD,
    sv402_opensearch: DWORD,
    sv402_activelocks: DWORD,
    sv402_numreqbuf: DWORD,
    sv402_sizreqbuf: DWORD,
    sv402_numbigbuf: DWORD,
    sv402_numfiletasks: DWORD,
    sv402_alertsched: DWORD,
    sv402_erroralert: DWORD,
    sv402_logonalert: DWORD,
    sv402_accessalert: DWORD,
    sv402_diskalert: DWORD,
    sv402_netioalert: DWORD,
    sv402_maxauditsz: DWORD,
    sv402_srvheuristics: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct ServerInfo403 {
    base: ServerInfo402,
    sv403_auditedevents: DWORD,
    sv403_autoprofile: DWORD,
    sv403_autopath: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct ServerInfo502 {
    sv502_sessopens: DWORD,
    sv502_sessvcs: DWORD,
    sv502_opensearch: DWORD,
    sv502_sizreqbuf: DWORD,
    sv502_initworkitems: DWORD,
    sv502_maxworkitems: DWORD,
    sv502_rawworkitems: DWORD,
    sv502_irpstacksize: DWORD,
    sv502_maxrawbuflen: DWORD,
    sv502_sessusers: DWORD,
    sv502_sessconns: DWORD,
    sv502_maxpagedmemoryusage: DWORD,
    sv502_maxnonpagedmemoryusage: DWORD,
    sv502_enablesoftcompat: BOOL,
    sv502_enableforcedlogoff: BOOL,
    sv502_timesource: BOOL,
    sv502_acceptdownlevelapis: BOOL,
    sv502_lmannounce: BOOL,
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct ServerInfo503 {
    base: ServerInfo502,
    sv503_domain: LPWSTR,
    sv503_maxcopyreadlen: DWORD,
    sv503_maxcopywritelen: DWORD,
    sv503_minkeepsearch: DWORD,
    sv503_maxkeepsearch: DWORD,
    sv503_minkeepcomplsearch: DWORD,
    sv503_maxkeepcomplsearch: DWORD,
    sv503_threadcountadd: DWORD,
    sv503_numblockthreads: DWORD,
    sv503_scavtimeout: DWORD,
    sv503_minrcvqueue: DWORD,
    sv503_minfreeworkitems: DWORD,
    sv503_xactmemsize: DWORD,
    sv503_threadpriority: DWORD,
    sv503_maxmpxct: DWORD,
    sv503_oplockbreakwait: DWORD,
    sv503_oplockbreakresponsewait: DWORD,
    sv503_enableoplocks: BOOL,
    sv503_enableoplockforceclose: BOOL,
    sv503_enablefcbopens: BOOL,
    sv503_enableraw: BOOL,
    sv503_enablesharednetdrives: BOOL,
    sv503_minfreeconnections: DWORD,
    sv503_maxfreeconnections: DWORD,
}

const _: () = {
    assert!(size_of::<ServerInfo402>() == 144);
    assert!(offset_of!(ServerInfo402, sv402_alerts) == 16);
    assert!(offset_of!(ServerInfo402, sv402_guestacct) == 40);
    assert!(offset_of!(ServerInfo402, sv402_srvheuristics) == 136);
    assert!(size_of::<ServerInfo403>() == 160);
    assert!(offset_of!(ServerInfo403, sv403_auditedevents) == 144);
    assert!(offset_of!(ServerInfo403, sv403_autopath) == 152);
    assert!(size_of::<ServerInfo502>() == 72);
    assert!(offset_of!(ServerInfo502, sv502_lmannounce) == 68);
    assert!(size_of::<ServerInfo503>() == 176);
    assert!(offset_of!(ServerInfo503, sv503_domain) == 72);
    assert!(offset_of!(ServerInfo503, sv503_maxcopyreadlen) == 80);
    assert!(offset_of!(ServerInfo503, sv503_maxfreeconnections) == 168);
};

fn with_preserved_last_error<R>(f: impl FnOnce() -> R) -> R {
    let saved = (!teb::current_raw().is_null()).then(teb::last_error);
    let result = f();
    if let Some(err) = saved {
        teb::set_last_error(err);
    }
    result
}

unsafe fn read_guest_struct<T: Copy>(ptr: LPVOID) -> Option<T> {
    let size = size_of::<T>();
    if ptr.is_null() || !guest_io_accessible(ptr as usize, size, false) {
        return None;
    }
    let mut raw = MaybeUninit::<T>::uninit();
    let dst = std::slice::from_raw_parts_mut(raw.as_mut_ptr().cast::<u8>(), size);
    if read_guest_io_bytes(ptr.cast::<u8>(), dst).is_err() {
        return None;
    }
    Some(raw.assume_init())
}

fn sanitize_line_text(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control() {
            clean.extend(ch.escape_default());
        } else {
            clean.push(ch);
        }
    }
    clean
}

unsafe fn read_wide_opt(p: LPWSTR) -> String {
    if p.is_null() {
        return "(null)".to_string();
    }
    match read_terminated_text(p as usize, true, MAX_DISPLAY_WCHARS) {
        Ok(s) => sanitize_line_text(&s),
        Err(_) => "<unreadable>".to_string(),
    }
}

fn format_hex_row(addr: usize, bytes: &[u8]) -> String {
    let mut line = String::with_capacity(96);
    let _ = write!(&mut line, "{addr:016x}: ");
    for i in 0..HEX_ROW_BYTES {
        if i < bytes.len() {
            let _ = write!(&mut line, "{:02x}", bytes[i]);
        } else {
            line.push_str("  ");
        }
        if i == 7 && bytes.len() > 8 {
            line.push('-');
        } else if i + 1 < HEX_ROW_BYTES {
            line.push(' ');
        }
    }
    line.push_str("  ");
    for &b in bytes {
        if (0x20..=0x7e).contains(&b) {
            line.push(b as char);
        } else {
            line.push('.');
        }
    }
    line
}

unsafe fn hex_dump_with_sink(
    start_addr: *const u8,
    bytes_to_dump: DWORD,
    mut sink: impl FnMut(&str),
) -> usize {
    with_preserved_last_error(|| {
        if start_addr.is_null() || bytes_to_dump == 0 {
            return 0;
        }
        let requested = bytes_to_dump as usize;
        let limit = requested.min(MAX_HEX_DUMP_BYTES);
        let base = start_addr as usize;
        let mut dumped = 0usize;
        let mut row = [0u8; HEX_ROW_BYTES];

        while dumped < limit {
            let Some(cur_addr) = base.checked_add(dumped) else {
                break;
            };
            let chunk = (limit - dumped).min(HEX_ROW_BYTES);
            if !guest_io_accessible(cur_addr, chunk, false)
                || read_guest_io_bytes(cur_addr as *const u8, &mut row[..chunk]).is_err()
            {
                let msg = format!("NetpHexDump: unreadable buffer at {cur_addr:#x}");
                sink(&msg);
                break;
            }
            let line = format_hex_row(cur_addr, &row[..chunk]);
            sink(&line);
            dumped += chunk;
        }

        if dumped == limit && requested > limit {
            let msg = format!(
                "NetpHexDump: truncated after {limit} of {requested} bytes"
            );
            sink(&msg);
        }
        dumped
    })
}

unsafe fn display_server_info_with_sink(
    level: DWORD,
    info: LPVOID,
    mut sink: impl FnMut(&str),
) -> bool {
    with_preserved_last_error(|| {
        if info.is_null() {
            let msg = format!("server info (level {level}): (null)");
            sink(&msg);
            return false;
        }
        match level {
            100 => {
                let Some(sv) = read_guest_struct::<ServerInfo100>(info) else {
                    let msg = format!("server info (level 100): unreadable buffer at {info:p}");
                    sink(&msg);
                    return false;
                };
                let name = read_wide_opt(sv.sv100_name);
                let msg = format!(
                    "server info (level 100): platform_id={} name={name}",
                    sv.sv100_platform_id
                );
                sink(&msg);
                true
            }
            101 => {
                let Some(sv) = read_guest_struct::<ServerInfo101>(info) else {
                    let msg = format!("server info (level 101): unreadable buffer at {info:p}");
                    sink(&msg);
                    return false;
                };
                let name = read_wide_opt(sv.sv101_name);
                let comment = read_wide_opt(sv.sv101_comment);
                let msg = format!(
                    "server info (level 101): platform_id={} name={name} version={}.{} type={:#x} comment={comment}",
                    sv.sv101_platform_id,
                    sv.sv101_version_major,
                    sv.sv101_version_minor,
                    sv.sv101_type,
                );
                sink(&msg);
                true
            }
            102 => {
                let Some(sv) = read_guest_struct::<ServerInfo102>(info) else {
                    let msg = format!("server info (level 102): unreadable buffer at {info:p}");
                    sink(&msg);
                    return false;
                };
                let name = read_wide_opt(sv.sv102_name);
                let comment = read_wide_opt(sv.sv102_comment);
                let userpath = read_wide_opt(sv.sv102_userpath);
                let msg = format!(
                    "server info (level 102): platform_id={} name={name} version={}.{} type={:#x} comment={comment} users={} disc={} hidden={} announce={} anndelta={} licenses={} userpath={userpath}",
                    sv.sv102_platform_id,
                    sv.sv102_version_major,
                    sv.sv102_version_minor,
                    sv.sv102_type,
                    sv.sv102_users,
                    sv.sv102_disc,
                    sv.sv102_hidden,
                    sv.sv102_announce,
                    sv.sv102_anndelta,
                    sv.sv102_licenses,
                );
                sink(&msg);
                true
            }
            402 => {
                let Some(sv) = read_guest_struct::<ServerInfo402>(info) else {
                    let msg = format!("server info (level 402): unreadable buffer at {info:p}");
                    sink(&msg);
                    return false;
                };
                let alerts = read_wide_opt(sv.sv402_alerts);
                let guest = read_wide_opt(sv.sv402_guestacct);
                let heuristics = read_wide_opt(sv.sv402_srvheuristics);
                let msg = format!(
                    "server info (level 402): security={} numadmin={} lanmask={:#x} connections={} shares={} openfiles={} alerts={alerts} guestacct={guest} heuristics={heuristics}",
                    sv.sv402_security,
                    sv.sv402_numadmin,
                    sv.sv402_lanmask,
                    sv.sv402_connections,
                    sv.sv402_shares,
                    sv.sv402_openfiles,
                );
                sink(&msg);
                true
            }
            403 => {
                let Some(sv) = read_guest_struct::<ServerInfo403>(info) else {
                    let msg = format!("server info (level 403): unreadable buffer at {info:p}");
                    sink(&msg);
                    return false;
                };
                let alerts = read_wide_opt(sv.base.sv402_alerts);
                let guest = read_wide_opt(sv.base.sv402_guestacct);
                let autopath = read_wide_opt(sv.sv403_autopath);
                let msg = format!(
                    "server info (level 403): security={} numadmin={} auditedevents={:#x} autoprofile={} alerts={alerts} guestacct={guest} autopath={autopath}",
                    sv.base.sv402_security,
                    sv.base.sv402_numadmin,
                    sv.sv403_auditedevents,
                    sv.sv403_autoprofile,
                );
                sink(&msg);
                true
            }
            502 => {
                let Some(sv) = read_guest_struct::<ServerInfo502>(info) else {
                    let msg = format!("server info (level 502): unreadable buffer at {info:p}");
                    sink(&msg);
                    return false;
                };
                let msg = format!(
                    "server info (level 502): sessopens={} sessvcs={} sizreqbuf={} initworkitems={} maxworkitems={} sessusers={} sessconns={} lmannounce={}",
                    sv.sv502_sessopens,
                    sv.sv502_sessvcs,
                    sv.sv502_sizreqbuf,
                    sv.sv502_initworkitems,
                    sv.sv502_maxworkitems,
                    sv.sv502_sessusers,
                    sv.sv502_sessconns,
                    sv.sv502_lmannounce,
                );
                sink(&msg);
                true
            }
            503 => {
                let Some(sv) = read_guest_struct::<ServerInfo503>(info) else {
                    let msg = format!("server info (level 503): unreadable buffer at {info:p}");
                    sink(&msg);
                    return false;
                };
                let domain = read_wide_opt(sv.sv503_domain);
                let msg = format!(
                    "server info (level 503): domain={domain} sessopens={} maxworkitems={} maxmpxct={} enableoplocks={} enableraw={} minfreeconnections={} maxfreeconnections={}",
                    sv.base.sv502_sessopens,
                    sv.base.sv502_maxworkitems,
                    sv.sv503_maxmpxct,
                    sv.sv503_enableoplocks,
                    sv.sv503_enableraw,
                    sv.sv503_minfreeconnections,
                    sv.sv503_maxfreeconnections,
                );
                sink(&msg);
                true
            }
            _ => {
                let msg = format!("server info (level {level}): unsupported level");
                sink(&msg);
                false
            }
        }
    })
}

unsafe extern "win64" fn netp_dbg_print(slots: *const u64) {
    with_preserved_last_error(|| {
        let mut args = VaList::new(slots.cast());
        let fmt: *const u8 = args.next_ptr();
        if fmt.is_null() || !guest_io_accessible(fmt as usize, 1, false) {
            return;
        }
        let _ = vDbgPrintEx(0, 0, fmt, args.as_ptr());
    });
}

// ---------------------------------------------------------------------------
// Exported Win64 entry points
// ---------------------------------------------------------------------------

win64_varargs_thunk!(NetpDbgPrint => netp_dbg_print, ());

pub unsafe extern "win64" fn NetpHexDump(start_addr: *const u8, bytes_to_dump: DWORD) {
    let _ = hex_dump_with_sink(start_addr, bytes_to_dump, |line| {
        log::info!(target: "debugstr", "{line}");
    });
}

pub unsafe extern "win64" fn NetpDbgDisplayServerInfo(level: DWORD, info: LPVOID) {
    let _ = display_server_info_with_sink(level, info, |line| {
        log::info!(target: "debugstr", "{line}");
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::netapi32::{NetApiBufferFree, NetServerGetInfo, NERR_SUCCESS};
    use std::ptr::{self, null, null_mut};

    #[test]
    fn netp_hex_dump_formats_rows_and_handles_negative_inputs() {
        unsafe {
            let old = teb::last_error();
            teb::set_last_error(0x24681357);

            // Positive: unaligned multi-row buffer with printable & non-printable bytes.
            let mut raw = [0u8; 21];
            let payload = b"Hello, World!\x00\x01\x7fAB\xff";
            raw[1..20].copy_from_slice(payload);
            let mut lines = Vec::new();
            let dumped = hex_dump_with_sink(raw.as_ptr().add(1), 19, |line| {
                lines.push(line.to_string());
            });
            assert_eq!(dumped, 19);
            assert_eq!(lines.len(), 2);
            assert!(lines[0].contains("48 65 6c 6c 6f 2c 20 57-6f 72 6c 64 21 00 01 7f  Hello, World!..."));
            assert!(lines[1].contains("41 42 ff"));
            assert!(lines[1].ends_with("  AB."));
            assert_eq!(teb::last_error(), 0x24681357);

            // Direct Win64 export succeeds without clobbering LastError.
            NetpHexDump(raw.as_ptr().add(1), 19);
            assert_eq!(teb::last_error(), 0x24681357);

            // Negative: null pointer and zero length emit nothing.
            let mut empty = Vec::new();
            assert_eq!(hex_dump_with_sink(null(), 16, |l| empty.push(l.to_string())), 0);
            assert_eq!(
                hex_dump_with_sink(raw.as_ptr(), 0, |l| empty.push(l.to_string())),
                0
            );
            assert!(empty.is_empty());

            // Negative: unreadable address fails cleanly without trapping.
            let mut bad = Vec::new();
            assert_eq!(
                hex_dump_with_sink(0x1000usize as *const u8, 8, |l| bad.push(l.to_string())),
                0
            );
            assert_eq!(bad.len(), 1);
            assert!(bad[0].contains("unreadable buffer"));
            assert_eq!(teb::last_error(), 0x24681357);

            teb::set_last_error(old);
        }
    }

    #[test]
    fn netp_dbg_display_server_info_handles_all_levels_and_negative_cases() {
        unsafe {
            let old = teb::last_error();
            teb::set_last_error(0xCAFEBABE);

            let mut name_w: Vec<u16> = "TESTSRV\0".encode_utf16().collect();
            let mut comment_w: Vec<u16> = "Unit test\0".encode_utf16().collect();
            let mut path_w: Vec<u16> = "C:\\Users\0".encode_utf16().collect();
            let mut domain_w: Vec<u16> = "WORKGROUP\0".encode_utf16().collect();

            // Positive: unaligned SERVER_INFO_100, 101, 102.
            let mut unaligned101 = [0u8; size_of::<ServerInfo101>() + 2];
            let p101 = unaligned101.as_mut_ptr().add(1).cast::<ServerInfo101>();
            p101.write_unaligned(ServerInfo101 {
                sv101_platform_id: 500,
                sv101_name: name_w.as_mut_ptr(),
                sv101_version_major: 10,
                sv101_version_minor: 0,
                sv101_type: 0x1001,
                sv101_comment: comment_w.as_mut_ptr(),
            });
            let mut lines = Vec::new();
            assert!(display_server_info_with_sink(101, p101.cast(), |l| {
                lines.push(l.to_string());
            }));
            assert_eq!(lines.len(), 1);
            assert!(lines[0].contains("name=TESTSRV"));
            assert!(lines[0].contains("version=10.0"));
            assert!(lines[0].contains("comment=Unit test"));

            let sv102 = ServerInfo102 {
                sv102_platform_id: 500,
                sv102_name: name_w.as_mut_ptr(),
                sv102_version_major: 10,
                sv102_version_minor: 0,
                sv102_type: 0x1001,
                sv102_comment: null_mut(),
                sv102_users: 20,
                sv102_disc: 15,
                sv102_hidden: 0,
                sv102_announce: 240,
                sv102_anndelta: 3000,
                sv102_licenses: 10,
                sv102_userpath: path_w.as_mut_ptr(),
            };
            lines.clear();
            assert!(display_server_info_with_sink(
                102,
                ptr::addr_of!(sv102) as LPVOID,
                |l| lines.push(l.to_string()),
            ));
            assert!(lines[0].contains("comment=(null)"));
            assert!(lines[0].contains("userpath=C:\\Users"));

            // Positive: live NetServerGetInfo buffer roundtrip.
            let mut live_buf: *mut u8 = null_mut();
            assert_eq!(NetServerGetInfo(null(), 100, &mut live_buf), NERR_SUCCESS);
            assert!(!live_buf.is_null());
            lines.clear();
            assert!(display_server_info_with_sink(100, live_buf.cast(), |l| {
                lines.push(l.to_string());
            }));
            assert!(lines[0].contains("platform_id=500"));
            NetpDbgDisplayServerInfo(100, live_buf.cast());
            assert_eq!(NetApiBufferFree(live_buf.cast()), NERR_SUCCESS);

            // Positive: level 503 with domain pointer.
            let mut sv503: ServerInfo503 = std::mem::zeroed();
            sv503.base.sv502_sessopens = 64;
            sv503.sv503_domain = domain_w.as_mut_ptr();
            sv503.sv503_maxmpxct = 50;
            lines.clear();
            assert!(display_server_info_with_sink(
                503,
                ptr::addr_of!(sv503) as LPVOID,
                |l| lines.push(l.to_string()),
            ));
            assert!(lines[0].contains("domain=WORKGROUP"));
            assert!(lines[0].contains("maxmpxct=50"));

            // Negative: null buffer, unreadable buffer, unsupported level.
            lines.clear();
            assert!(!display_server_info_with_sink(100, null_mut(), |l| {
                lines.push(l.to_string());
            }));
            assert!(lines[0].contains("(null)"));

            lines.clear();
            assert!(!display_server_info_with_sink(
                100,
                0x1000usize as LPVOID,
                |l| lines.push(l.to_string()),
            ));
            assert!(lines[0].contains("unreadable buffer"));

            lines.clear();
            assert!(!display_server_info_with_sink(
                999,
                ptr::addr_of!(sv102) as LPVOID,
                |l| lines.push(l.to_string()),
            ));
            assert!(lines[0].contains("unsupported level"));
            assert_eq!(teb::last_error(), 0xCAFEBABE);

            teb::set_last_error(old);
        }
    }

    #[test]
    fn netp_dbg_print_formats_varargs_and_rejects_invalid_inputs() {
        #[cfg(target_arch = "x86_64")]
        type Thunk = unsafe extern "win64" fn();
        #[cfg(not(target_arch = "x86_64"))]
        type Thunk = unsafe extern "win64" fn(
            u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64,
        );
        let _: Thunk = NetpDbgPrint;

        unsafe {
            let old = teb::last_error();
            teb::set_last_error(0x55AA1234);

            // Positive: %n observes formatted byte count through vDbgPrintEx.
            let mut count = -1i32;
            let fmt = b"net=%s:%04X%n\0".as_ptr() as u64;
            let slots = [
                fmt,
                b"srv\0".as_ptr() as u64,
                0x2a,
                ptr::addr_of_mut!(count) as u64,
            ];
            netp_dbg_print(slots.as_ptr());
            assert_eq!(count, 12);
            assert_eq!(teb::last_error(), 0x55AA1234);

            #[cfg(not(target_arch = "x86_64"))]
            {
                count = -1;
                NetpDbgPrint(
                    b"%u:%x%n\0".as_ptr() as u64,
                    7,
                    0xbc,
                    ptr::addr_of_mut!(count) as u64,
                    0, 0, 0, 0, 0, 0, 0, 0,
                );
                assert_eq!(count, 4);
            }

            // Negative: null format, unreadable format, and unsupported %f do not crash or write %n.
            count = -1;
            let null_slots = [0u64, ptr::addr_of_mut!(count) as u64];
            netp_dbg_print(null_slots.as_ptr());
            assert_eq!(count, -1);

            let bad_slots = [0x1000u64, ptr::addr_of_mut!(count) as u64];
            netp_dbg_print(bad_slots.as_ptr());
            assert_eq!(count, -1);

            let float_slots = [
                b"%f%n\0".as_ptr() as u64,
                0,
                ptr::addr_of_mut!(count) as u64,
            ];
            netp_dbg_print(float_slots.as_ptr());
            assert_eq!(count, -1);
            assert_eq!(teb::last_error(), 0x55AA1234);

            teb::set_last_error(old);
        }
    }
}
