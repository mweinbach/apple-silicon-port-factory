// Ported from Wine 11.23 dlls/jsproxy/ (LGPL-2.1-or-later)
//! `jsproxy.dll`: Windows AutoProxy (PAC) script loader and evaluator
//! (`InternetInitializeAutoProxyDll`, `InternetDeInitializeAutoProxyDll`,
//! `InternetGetProxyInfo`, `DetectAutoProxyUrl`, plus `*Ex` variants).
//!
//! Includes a pure-Rust PAC `FindProxyForURL(url, host)` interpreter supporting
//! standard RFC/Netscape PAC helper functions (`isPlainHostName`, `dnsDomainIs`,
//! `localHostOrDomainIs`, `shExpMatch`, `isInNet`, `dnsResolve`, `myIpAddress`,
//! `isResolvable`, `dnsDomainLevels`) so callers get real proxy routing without
//! requiring an external JScript engine.

use crate::kernel32::memory::GlobalAlloc;
use crate::strings::{read_ansi_len, read_ansi_z, write_ansi_z, DEFAULT_MAX_STR_LEN};
use crate::teb::set_last_error;
use crate::types::{BOOL, DWORD, FALSE, LPCSTR, LPSTR, LPVOID, TRUE};
use std::ffi::CStr;
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (101, "InternetInitializeAutoProxyDll"),
    (102, "InternetDeInitializeAutoProxyDll"),
    (103, "InternetGetProxyInfo"),
    (104, "InternetInitializeAutoProxyDllEx"),
    (105, "InternetDeInitializeAutoProxyDllEx"),
    (106, "InternetGetProxyInfoEx"),
];

const ERROR_INVALID_PARAMETER: DWORD = 87;
const ERROR_INSUFFICIENT_BUFFER: DWORD = 122;
const ERROR_NOT_ENOUGH_MEMORY: DWORD = 8;
const ERROR_CAN_NOT_COMPLETE: DWORD = 1003;
const ERROR_FILE_NOT_FOUND: DWORD = 2;
const ERROR_WINHTTP_AUTODETECTION_FAILED: DWORD = 12180;

const GPTR: u32 = 0x0040;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AutoProxyScriptBuffer {
    pub dw_struct_size: DWORD,
    pub lpsz_script_buffer: LPSTR,
    pub dw_script_buffer_size: DWORD,
}

static PAC_SCRIPT: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn pac_slot() -> &'static Mutex<Option<String>> {
    PAC_SCRIPT.get_or_init(|| Mutex::new(None))
}

// ---------------------------------------------------------------------------
// Standard PAC helper functions (Netscape PAC specification)
// ---------------------------------------------------------------------------

fn pac_is_plain_host_name(host: &str) -> bool {
    !host.contains('.')
}

fn pac_dns_domain_is(host: &str, domain: &str) -> bool {
    let h = host.to_ascii_lowercase();
    let d = domain.to_ascii_lowercase();
    h.ends_with(&d)
}

fn pac_local_host_or_domain_is(host: &str, hostdom: &str) -> bool {
    let h = host.to_ascii_lowercase();
    let hd = hostdom.to_ascii_lowercase();
    h == hd || hd.starts_with(&format!("{h}."))
}

fn pac_dns_domain_levels(host: &str) -> usize {
    host.bytes().filter(|&b| b == b'.').count()
}

fn pac_sh_exp_match(text: &str, pattern: &str) -> bool {
    let t: Vec<char> = text.chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    let (mut ti, mut pi) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn pac_dns_resolve(host: &str) -> Option<String> {
    if let Ok(v4) = host.parse::<Ipv4Addr>() {
        return Some(v4.to_string());
    }
    let iter = (host, 0u16).to_socket_addrs().ok()?;
    for sa in iter {
        if let IpAddr::V4(v4) = sa.ip() {
            return Some(v4.to_string());
        }
    }
    None
}

fn pac_my_ip_address() -> String {
    unsafe {
        let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut head) == 0 && !head.is_null() {
            let mut cur = head;
            let mut found = None;
            while !cur.is_null() {
                let ifa = &*cur;
                if !ifa.ifa_addr.is_null()
                    && (ifa.ifa_flags & (libc::IFF_LOOPBACK as u32)) == 0
                    && (*ifa.ifa_addr).sa_family as i32 == libc::AF_INET
                {
                    let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                    if !ip.is_unspecified() {
                        found = Some(ip.to_string());
                        break;
                    }
                }
                cur = ifa.ifa_next;
            }
            libc::freeifaddrs(head);
            if let Some(ip) = found {
                return ip;
            }
        }
    }
    "127.0.0.1".to_string()
}

fn pac_is_in_net(host: &str, pattern: &str, mask: &str) -> bool {
    let ip_str = match host.parse::<Ipv4Addr>() {
        Ok(ip) => ip.to_string(),
        Err(_) => match pac_dns_resolve(host) {
            Some(s) => s,
            None => return false,
        },
    };
    let (Ok(h), Ok(p), Ok(m)) = (
        ip_str.parse::<Ipv4Addr>(),
        pattern.parse::<Ipv4Addr>(),
        mask.parse::<Ipv4Addr>(),
    ) else {
        return false;
    };
    (u32::from(h) & u32::from(m)) == (u32::from(p) & u32::from(m))
}

// ---------------------------------------------------------------------------
// Lightweight PAC FindProxyForURL(url, host) evaluator
// ---------------------------------------------------------------------------

const MAX_PAC_DEPTH: usize = 64;

fn strip_js_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    let mut in_quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && i + 1 < bytes.len() {
                out.push('\\');
                if let Some(next_ch) = src.get(i + 1..).and_then(|s| s.chars().next()) {
                    out.push(next_ch);
                    i += 1 + next_ch.len_utf8();
                } else {
                    i += 1;
                }
                continue;
            }
            if let Some(ch) = src.get(i..).and_then(|s| s.chars().next()) {
                out.push(ch);
                if b == q {
                    in_quote = None;
                }
                i += ch.len_utf8();
            } else {
                break;
            }
            continue;
        }
        if b == b'"' || b == b'\'' {
            in_quote = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if let Some(ch) = src.get(i..).and_then(|s| s.chars().next()) {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn unquote_js_string(s: &str) -> Option<String> {
    let t = s.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        Some(t[1..t.len() - 1].to_string())
    } else {
        None
    }
}

fn eval_str_expr(expr: &str, url: &str, host: &str, depth: usize) -> Option<String> {
    if depth >= MAX_PAC_DEPTH {
        return None;
    }
    let t = expr.trim();
    if let Some(s) = unquote_js_string(t) {
        return Some(s);
    }
    if t == "url" {
        return Some(url.to_string());
    }
    if t == "host" {
        return Some(host.to_string());
    }
    if t == "myIpAddress()" {
        return Some(pac_my_ip_address());
    }
    if let Some(inner) = t.strip_prefix("dnsResolve(").and_then(|r| r.strip_suffix(')')) {
        let h = eval_str_expr(inner, url, host, depth + 1)?;
        return pac_dns_resolve(&h);
    }
    None
}

fn split_top_level_args(s: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for ch in s.chars() {
        if let Some(q) = quote {
            cur.push(ch);
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                cur.push(ch);
            }
            '(' => {
                depth += 1;
                cur.push(ch);
            }
            ')' => {
                depth -= 1;
                cur.push(ch);
            }
            ',' if depth == 0 => {
                args.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() {
        args.push(cur.trim().to_string());
    }
    args
}

fn split_top_level_op<'a>(expr: &'a str, op: &str) -> Option<(&'a str, &'a str)> {
    let bytes = expr.as_bytes();
    let op_bytes = op.as_bytes();
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i + op_bytes.len() <= bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {
                if depth == 0 && &bytes[i..i + op_bytes.len()] == op_bytes {
                    if expr.is_char_boundary(i) && expr.is_char_boundary(i + op_bytes.len()) {
                        return Some((&expr[..i], &expr[i + op_bytes.len()..]));
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn eval_bool_expr(expr: &str, url: &str, host: &str, depth: usize) -> bool {
    if depth >= MAX_PAC_DEPTH {
        return false;
    }
    let t = expr.trim();
    if t.is_empty() {
        return false;
    }
    if t.starts_with('(') && t.ends_with(')') {
        // Check matching outer parens.
        let mut paren_depth = 0i32;
        let mut wraps_all = true;
        for (idx, ch) in t.char_indices() {
            match ch {
                '(' => paren_depth += 1,
                ')' => {
                    paren_depth -= 1;
                    if paren_depth == 0 && idx + 1 < t.len() {
                        wraps_all = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if wraps_all {
            return eval_bool_expr(&t[1..t.len() - 1], url, host, depth + 1);
        }
    }
    if let Some((lhs, rhs)) = split_top_level_op(t, "||") {
        return eval_bool_expr(lhs, url, host, depth + 1)
            || eval_bool_expr(rhs, url, host, depth + 1);
    }
    if let Some((lhs, rhs)) = split_top_level_op(t, "&&") {
        return eval_bool_expr(lhs, url, host, depth + 1)
            && eval_bool_expr(rhs, url, host, depth + 1);
    }
    if let Some(rest) = t.strip_prefix('!') {
        return !eval_bool_expr(rest, url, host, depth + 1);
    }
    if let Some((lhs, rhs)) = split_top_level_op(t, "===") {
        return matches!(
            (
                eval_str_expr(lhs, url, host, depth + 1),
                eval_str_expr(rhs, url, host, depth + 1),
            ),
            (Some(a), Some(b)) if a == b
        );
    }
    if let Some((lhs, rhs)) = split_top_level_op(t, "!==") {
        return matches!(
            (
                eval_str_expr(lhs, url, host, depth + 1),
                eval_str_expr(rhs, url, host, depth + 1),
            ),
            (Some(a), Some(b)) if a != b
        );
    }
    if let Some((lhs, rhs)) = split_top_level_op(t, "==") {
        return matches!(
            (
                eval_str_expr(lhs, url, host, depth + 1),
                eval_str_expr(rhs, url, host, depth + 1),
            ),
            (Some(a), Some(b)) if a == b
        );
    }
    if let Some((lhs, rhs)) = split_top_level_op(t, "!=") {
        return matches!(
            (
                eval_str_expr(lhs, url, host, depth + 1),
                eval_str_expr(rhs, url, host, depth + 1),
            ),
            (Some(a), Some(b)) if a != b
        );
    }
    if t == "true" {
        return true;
    }
    if t == "false" {
        return false;
    }
    if let Some(paren) = t.find('(') {
        if t.ends_with(')') {
            let fname = t[..paren].trim();
            let args = split_top_level_args(&t[paren + 1..t.len() - 1]);
            match fname {
                "isPlainHostName" if args.len() == 1 => {
                    return eval_str_expr(&args[0], url, host, depth + 1)
                        .is_some_and(|h| pac_is_plain_host_name(&h));
                }
                "dnsDomainIs" if args.len() == 2 => {
                    if let (Some(h), Some(d)) = (
                        eval_str_expr(&args[0], url, host, depth + 1),
                        eval_str_expr(&args[1], url, host, depth + 1),
                    ) {
                        return pac_dns_domain_is(&h, &d);
                    }
                }
                "localHostOrDomainIs" if args.len() == 2 => {
                    if let (Some(h), Some(hd)) = (
                        eval_str_expr(&args[0], url, host, depth + 1),
                        eval_str_expr(&args[1], url, host, depth + 1),
                    ) {
                        return pac_local_host_or_domain_is(&h, &hd);
                    }
                }
                "shExpMatch" if args.len() == 2 => {
                    if let (Some(s), Some(p)) = (
                        eval_str_expr(&args[0], url, host, depth + 1),
                        eval_str_expr(&args[1], url, host, depth + 1),
                    ) {
                        return pac_sh_exp_match(&s, &p);
                    }
                }
                "isInNet" if args.len() == 3 => {
                    if let (Some(h), Some(p), Some(m)) = (
                        eval_str_expr(&args[0], url, host, depth + 1),
                        eval_str_expr(&args[1], url, host, depth + 1),
                        eval_str_expr(&args[2], url, host, depth + 1),
                    ) {
                        return pac_is_in_net(&h, &p, &m);
                    }
                }
                "isResolvable" if args.len() == 1 => {
                    return eval_str_expr(&args[0], url, host, depth + 1)
                        .and_then(|h| pac_dns_resolve(&h))
                        .is_some();
                }
                "dnsDomainLevels" if args.len() == 1 => {
                    return eval_str_expr(&args[0], url, host, depth + 1)
                        .is_some_and(|h| pac_dns_domain_levels(&h) > 0);
                }
                _ => {}
            }
        }
    }
    false
}

fn find_matching_delim(s: &str, open_idx: usize, open: u8, close: u8) -> Option<usize> {
    let b = s.as_bytes();
    if open_idx >= b.len() || b[open_idx] != open {
        return None;
    }
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut i = open_idx;
    while i < b.len() {
        let ch = b[i];
        if let Some(q) = quote {
            if ch == b'\\' && i + 1 < b.len() {
                i += 2;
                continue;
            }
            if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if ch == b'"' || ch == b'\'' {
            quote = Some(ch);
        } else if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn find_top_level_semi(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < b.len() {
        let ch = b[i];
        if let Some(q) = quote {
            if ch == b'\\' && i + 1 < b.len() {
                i += 2;
                continue;
            }
            if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if ch == b'"' || ch == b'\'' {
            quote = Some(ch);
        } else if ch == b';' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Scan a single statement (`{ ... }`, `if (...) <stmt> [else <stmt>]`, or `;`-terminated)
/// returning `(body_slice_to_eval, next_pos_in_block)`.
fn scan_pac_stmt(block: &str, start: usize, depth: usize) -> Option<(&str, usize)> {
    if depth >= MAX_PAC_DEPTH {
        return None;
    }
    let bytes = block.as_bytes();
    let mut p = start;
    while p < bytes.len() && bytes[p].is_ascii_whitespace() {
        p += 1;
    }
    if p >= bytes.len() {
        return None;
    }
    if bytes[p] == b'{' {
        let end = find_matching_delim(block, p, b'{', b'}')?;
        return Some((block.get(p + 1..end)?, end + 1));
    }
    let rest = block.get(p..)?;
    if rest.starts_with("if")
        && rest
            .as_bytes()
            .get(2)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'(')
    {
        let cond_rel = rest.find('(')?;
        let cond_end = find_matching_delim(block, p + cond_rel, b'(', b')')?;
        let (_, mut end) = scan_pac_stmt(block, cond_end + 1, depth + 1)?;
        let mut probe = end;
        while probe < bytes.len() && bytes[probe].is_ascii_whitespace() {
            probe += 1;
        }
        if block.get(probe..).is_some_and(|r| {
            r.starts_with("else")
                && r.as_bytes()
                    .get(4)
                    .is_some_and(|b| b.is_ascii_whitespace() || *b == b'{')
        }) {
            let (_, else_end) = scan_pac_stmt(block, probe + 4, depth + 1)?;
            end = else_end;
        }
        return Some((block.get(p..end)?, end));
    }
    let semi = find_top_level_semi(rest)
        .map(|r| p + r)
        .unwrap_or(bytes.len());
    Some((block.get(p..semi)?, (semi + 1).min(bytes.len())))
}

fn eval_pac_block(block: &str, url: &str, host: &str, depth: usize) -> Option<String> {
    if depth >= MAX_PAC_DEPTH {
        return None;
    }
    let mut pos = 0usize;
    let bytes = block.as_bytes();
    while pos < bytes.len() {
        while pos < bytes.len() && (bytes[pos].is_ascii_whitespace() || bytes[pos] == b';') {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let rest = block.get(pos..)?;
        if rest.starts_with("if")
            && rest
                .as_bytes()
                .get(2)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'(')
        {
            let cond_rel = rest.find('(')?;
            let cond_start = pos + cond_rel;
            let cond_end = find_matching_delim(block, cond_start, b'(', b')')?;
            let cond_str = block.get(cond_start + 1..cond_end)?;
            let cond_val = eval_bool_expr(cond_str, url, host, depth + 1);
            let (then_block, after_then) = scan_pac_stmt(block, cond_end + 1, depth + 1)?;

            let mut next_pos = after_then;
            let mut else_block: Option<&str> = None;
            let mut probe = after_then;
            while probe < bytes.len() && bytes[probe].is_ascii_whitespace() {
                probe += 1;
            }
            if block.get(probe..).is_some_and(|r| {
                r.starts_with("else")
                    && r.as_bytes()
                        .get(4)
                        .is_some_and(|b| b.is_ascii_whitespace() || *b == b'{')
            }) {
                let (eb, e_end) = scan_pac_stmt(block, probe + 4, depth + 1)?;
                else_block = Some(eb);
                next_pos = e_end;
            }

            if cond_val {
                if let Some(res) = eval_pac_block(then_block, url, host, depth + 1) {
                    return Some(res);
                }
            } else if let Some(eb) = else_block {
                if let Some(res) = eval_pac_block(eb, url, host, depth + 1) {
                    return Some(res);
                }
            }
            pos = next_pos;
            continue;
        }
        if rest.starts_with("return")
            && rest
                .as_bytes()
                .get(6)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'"' || *b == b'\'')
        {
            let semi = find_top_level_semi(rest).unwrap_or(rest.len());
            let expr = rest.get(6..semi)?.trim();
            if let Some(val) = eval_str_expr(expr, url, host, depth + 1) {
                return Some(val);
            }
            pos += (semi + 1).min(rest.len());
            continue;
        }
        // Skip unrecognized statement up to next top-level `;` or newline.
        let step = find_top_level_semi(rest)
            .or_else(|| rest.find('\n'))
            .map(|i| i + 1)
            .unwrap_or(rest.len());
        pos += step.max(1);
    }
    None
}

fn evaluate_pac(script: &str, url: &str, host: &str) -> Option<String> {
    let clean = strip_js_comments(script);
    let fn_pos = clean.find("FindProxyForURL")?;
    let brace_rel = clean.get(fn_pos..)?.find('{')?;
    let body_open = fn_pos + brace_rel;
    let body_close = find_matching_delim(&clean, body_open, b'{', b'}')?;
    let body = clean.get(body_open + 1..body_close)?;
    eval_pac_block(body, url, host, 0)
}

fn load_pac_from_path(raw_path: &str) -> Option<String> {
    if let Ok(s) = std::fs::read_to_string(raw_path) {
        return Some(s);
    }
    let host_path = crate::path::to_host(raw_path)?;
    std::fs::read_to_string(host_path).ok()
}

// ---------------------------------------------------------------------------
// Exported jsproxy.dll functions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn InternetInitializeAutoProxyDll(
    _dw_version: DWORD,
    lpsz_downloaded_temp_file: LPSTR,
    _lpsz_mime: LPSTR,
    _lp_auto_proxy_callbacks: LPVOID,
    lp_auto_proxy_script_buffer: *const AutoProxyScriptBuffer,
) -> BOOL {
    let script = if !lp_auto_proxy_script_buffer.is_null() {
        let buf = std::ptr::read_unaligned(lp_auto_proxy_script_buffer);
        if buf.dw_struct_size as usize != std::mem::size_of::<AutoProxyScriptBuffer>()
            || buf.lpsz_script_buffer.is_null()
            || buf.dw_script_buffer_size == 0
        {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        read_ansi_len(buf.lpsz_script_buffer, buf.dw_script_buffer_size as usize)
    } else if !lpsz_downloaded_temp_file.is_null() {
        let file_path = read_ansi_z(lpsz_downloaded_temp_file, DEFAULT_MAX_STR_LEN);
        match load_pac_from_path(&file_path) {
            Some(s) => s,
            None => {
                set_last_error(ERROR_FILE_NOT_FOUND);
                return FALSE;
            }
        }
    } else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };

    *pac_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(script);
    TRUE
}

pub unsafe extern "win64" fn InternetDeInitializeAutoProxyDll(
    _lpsz_mime: LPSTR,
    _dw_reserved: DWORD,
) -> BOOL {
    *pac_slot().lock().unwrap_or_else(|e| e.into_inner()) = None;
    TRUE
}

pub unsafe extern "win64" fn InternetGetProxyInfo(
    lpsz_url: LPCSTR,
    dw_url_length: DWORD,
    lpsz_url_host_name: LPCSTR,
    dw_url_host_name_length: DWORD,
    lplpsz_proxy_host_name: *mut LPSTR,
    lpdw_proxy_host_name_length: *mut DWORD,
) -> BOOL {
    if lpsz_url.is_null() || lplpsz_proxy_host_name.is_null() || lpdw_proxy_host_name_length.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let script = {
        let guard = pac_slot().lock().unwrap_or_else(|e| e.into_inner());
        guard.clone()
    };
    let Some(script) = script else {
        set_last_error(ERROR_CAN_NOT_COMPLETE);
        return FALSE;
    };

    let url = if dw_url_length > 0 {
        read_ansi_len(lpsz_url, dw_url_length as usize)
    } else {
        read_ansi_z(lpsz_url, DEFAULT_MAX_STR_LEN)
    };
    let host = if !lpsz_url_host_name.is_null() {
        if dw_url_host_name_length > 0 {
            read_ansi_len(lpsz_url_host_name, dw_url_host_name_length as usize)
        } else {
            read_ansi_z(lpsz_url_host_name, DEFAULT_MAX_STR_LEN)
        }
    } else {
        extract_host_from_url(&url)
    };

    let Some(result) = evaluate_pac(&script, &url, &host) else {
        set_last_error(ERROR_CAN_NOT_COMPLETE);
        return FALSE;
    };

    let needed = result.len() + 1;
    let mem = GlobalAlloc(GPTR, needed) as *mut u8;
    if mem.is_null() {
        set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    write_ansi_z(mem, needed, &result);
    std::ptr::write_unaligned(lplpsz_proxy_host_name, mem);
    std::ptr::write_unaligned(lpdw_proxy_host_name_length, needed as DWORD);
    TRUE
}

fn extract_host_from_url(url: &str) -> String {
    let after = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url);
    let authority = after.split(['/', '?', '#']).next().unwrap_or("");
    authority.split(':').next().unwrap_or("").to_string()
}

pub unsafe extern "win64" fn InternetInitializeAutoProxyDllEx(
    dw_version: DWORD,
    lpsz_downloaded_temp_file: LPSTR,
    lpsz_mime: LPSTR,
    lp_auto_proxy_callbacks: LPVOID,
    lp_auto_proxy_script_buffer: *const AutoProxyScriptBuffer,
    _reserved: LPVOID,
) -> BOOL {
    InternetInitializeAutoProxyDll(
        dw_version,
        lpsz_downloaded_temp_file,
        lpsz_mime,
        lp_auto_proxy_callbacks,
        lp_auto_proxy_script_buffer,
    )
}

pub unsafe extern "win64" fn InternetDeInitializeAutoProxyDllEx(
    lpsz_mime: LPSTR,
    dw_reserved: DWORD,
    _reserved: LPVOID,
) -> BOOL {
    InternetDeInitializeAutoProxyDll(lpsz_mime, dw_reserved)
}

pub unsafe extern "win64" fn InternetGetProxyInfoEx(
    lpsz_url: LPCSTR,
    dw_url_length: DWORD,
    lpsz_url_host_name: LPCSTR,
    dw_url_host_name_length: DWORD,
    lplpsz_proxy_host_name: *mut LPSTR,
    lpdw_proxy_host_name_length: *mut DWORD,
    _reserved: LPVOID,
) -> BOOL {
    InternetGetProxyInfo(
        lpsz_url,
        dw_url_length,
        lpsz_url_host_name,
        dw_url_host_name_length,
        lplpsz_proxy_host_name,
        lpdw_proxy_host_name_length,
    )
}

pub unsafe extern "win64" fn DetectAutoProxyUrl(
    lpsz_auto_proxy_url: LPSTR,
    dw_auto_proxy_url_length: DWORD,
    dw_detect_flags: DWORD,
) -> BOOL {
    if lpsz_auto_proxy_url.is_null() || dw_auto_proxy_url_length == 0 || dw_detect_flags == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Ok(pac_url) = std::env::var("PORT_WPAD_URL").or_else(|_| std::env::var("WPAD_URL")) {
        if !pac_url.is_empty() {
            if (dw_auto_proxy_url_length as usize) <= pac_url.len() {
                set_last_error(ERROR_INSUFFICIENT_BUFFER);
                return FALSE;
            }
            write_ansi_z(lpsz_auto_proxy_url, dw_auto_proxy_url_length as usize, &pac_url);
            return TRUE;
        }
    }
    // Check if host DNS resolves `wpad` when DNS_A detection (0x2) is requested.
    if (dw_detect_flags & 0x2) != 0 {
        if let Ok(mut it) = ("wpad", 80u16).to_socket_addrs() {
            if it.next().is_some() {
                let candidate = "http://wpad/wpad.dat";
                if (dw_auto_proxy_url_length as usize) <= candidate.len() {
                    set_last_error(ERROR_INSUFFICIENT_BUFFER);
                    return FALSE;
                }
                write_ansi_z(lpsz_auto_proxy_url, dw_auto_proxy_url_length as usize, candidate);
                return TRUE;
            }
        }
    }
    set_last_error(ERROR_WINHTTP_AUTODETECTION_FAILED);
    let _ = CStr::from_bytes_with_nul(b"\0");
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::GlobalFree;

    #[test]
    fn pac_script_evaluation_and_lifecycle() {
        unsafe {
            let pac = concat!(
                "function FindProxyForURL(url, host) {\n",
                "  // Local traffic direct\n",
                "  if (isPlainHostName(host) || dnsDomainIs(host, \".local\")) {\n",
                "    return \"DIRECT\";\n",
                "  }\n",
                "  if (shExpMatch(host, \"*.corp.example.com\")) {\n",
                "    return \"PROXY proxy.corp.example.com:8080\";\n",
                "  }\n",
                "  if (isInNet(host, \"10.0.0.0\", \"255.0.0.0\")) {\n",
                "    return \"DIRECT\";\n",
                "  }\n",
                "  return \"PROXY default.proxy:3128; DIRECT\";\n",
                "}\n"
            );
            let mut pac_bytes = pac.as_bytes().to_vec();
            let sb = AutoProxyScriptBuffer {
                dw_struct_size: std::mem::size_of::<AutoProxyScriptBuffer>() as DWORD,
                lpsz_script_buffer: pac_bytes.as_mut_ptr(),
                dw_script_buffer_size: pac_bytes.len() as DWORD,
            };
            assert_eq!(
                InternetInitializeAutoProxyDll(
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &sb,
                ),
                TRUE
            );

            let check = |url: &str, host: &str, expected: &str| {
                let mut out: LPSTR = std::ptr::null_mut();
                let mut out_len: DWORD = 0;
                assert_eq!(
                    InternetGetProxyInfo(
                        url.as_ptr(),
                        url.len() as DWORD,
                        host.as_ptr(),
                        host.len() as DWORD,
                        &mut out,
                        &mut out_len,
                    ),
                    TRUE
                );
                assert!(!out.is_null());
                assert_eq!(read_ansi_z(out, out_len as usize), expected);
                GlobalFree(out as LPVOID);
            };

            check("http://intranet/", "intranet", "DIRECT");
            check("http://printer.local/", "printer.local", "DIRECT");
            check(
                "https://app.corp.example.com/api",
                "app.corp.example.com",
                "PROXY proxy.corp.example.com:8080",
            );
            check("http://10.1.2.3/health", "10.1.2.3", "DIRECT");
            check(
                "https://example.org/",
                "example.org",
                "PROXY default.proxy:3128; DIRECT",
            );

            assert_eq!(InternetDeInitializeAutoProxyDll(std::ptr::null_mut(), 0), TRUE);

            // After deinit, InternetGetProxyInfo must fail cleanly.
            let mut out: LPSTR = std::ptr::null_mut();
            let mut out_len: DWORD = 0;
            assert_eq!(
                InternetGetProxyInfo(
                    b"http://example.org/".as_ptr(),
                    19,
                    b"example.org".as_ptr(),
                    11,
                    &mut out,
                    &mut out_len,
                ),
                FALSE
            );
        }
    }

    #[test]
    fn detect_auto_proxy_validates_args() {
        unsafe {
            assert_eq!(DetectAutoProxyUrl(std::ptr::null_mut(), 0, 1), FALSE);
            let mut buf = [0u8; 256];
            assert_eq!(DetectAutoProxyUrl(buf.as_mut_ptr(), 256, 0), FALSE);
        }
    }

    #[test]
    fn pac_else_if_utf8_unknown_eq_and_recursion_depth() {
        let pac = concat!(
            "function FindProxyForURL(url, host) {\n",
            "  if (unknownFn(host) == otherUnknown(host)) {\n",
            "    return \"PROXY wrong:1\";\n",
            "  } else if (host == \"café.local\") {\n",
            "    return \"PROXY utf8.proxy:8080\";\n",
            "  } else if (shExpMatch(host, \"*.mid\")) {\n",
            "    return \"PROXY mid.proxy:8080\";\n",
            "  } else {\n",
            "    return \"DIRECT\";\n",
            "  }\n",
            "}\n"
        );
        assert_eq!(
            evaluate_pac(pac, "http://café.local/", "café.local").as_deref(),
            Some("PROXY utf8.proxy:8080")
        );
        assert_eq!(
            evaluate_pac(pac, "http://a.mid/", "a.mid").as_deref(),
            Some("PROXY mid.proxy:8080")
        );
        assert_eq!(
            evaluate_pac(pac, "http://other.test/", "other.test").as_deref(),
            Some("DIRECT")
        );

        // Deeply nested expression must not overflow the host stack.
        let deep = format!(
            "function FindProxyForURL(url, host) {{ if ({}true{}) return \"DIRECT\"; return \"PROXY safe:80\"; }}",
            "(".repeat(256),
            ")".repeat(256),
        );
        assert_eq!(
            evaluate_pac(&deep, "http://x/", "x").as_deref(),
            Some("PROXY safe:80")
        );
    }
}
