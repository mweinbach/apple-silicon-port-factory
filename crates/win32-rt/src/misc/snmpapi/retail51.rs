//! Verified retail Windows x64 `snmpapi.dll` guest-local implementation for
//! `SnmpSvcAddrToSocket`, replacing the resolvable Wine 12 stub row in
//! `db/wine12_exports.tsv`.
//!
//! # Factual ABI and behavior evidence
//! Verified via read-only `xcrun llvm-objdump -p -d -s` against the SHA-256
//! verified Microsoft Windows 10 x64 `snmpapi.dll` reference binary
//! (`4623bf71287ff81e28f12100c55ca7bb3e078851e97f462925a3e8766f2439a5`,
//! ImageBase `0x180000000`, 38 exports):
//!
//! - **Implemented (1 export — strictly guest-local subset)**:
//!   - `SnmpSvcAddrToSocket` (retail ordinal `#2`, RVA `0x21d0`):
//!     `BOOL WINAPI SnmpSvcAddrToSocket(LPSTR addrText, struct sockaddr *addrEncoding)`.
//!     1. Parses IPX syntax matching retail `SnmpSvcAddrIsIpx` (ordinal `#1`,
//!        RVA `0x20f0`, hex helpers `0x23c4`/`0x2410`/`0x2460`): either 12 ASCII
//!        hex digits (`netnum = 0`, 6-byte `nodenum`) or 8 ASCII hex digits +
//!        `'.'` + 12 ASCII hex digits (4-byte `netnum`, 6-byte `nodenum`).
//!        Following retail `0x1800021fd..0x1800022a8`, if the guest-local hosts
//!        table resolves that name to an IP address, that IP encoding wins;
//!        otherwise writes the 14-byte `SOCKADDR_IPX` (`sa_family = AF_IPX (6)`
//!        at `+0x00`, `sa_netnum` at `+0x02`, `sa_nodenum` at `+0x06`,
//!        `sa_socket = htons(0x9010)` = `[0x90, 0x10]` at `+0x0c`) and returns
//!        `TRUE`.
//!     2. Matches broadcast `"255.255.255.255"` (retail `0x1800022a9..0x180002304`)
//!        and encodes a 16-byte `SOCKADDR_IN` (`AF_INET = 2`, `snmptrap/udp`
//!        port in network byte order defaulting to `162` = `0x00a2`,
//!        `255.255.255.255`, zeroed `sin_zero`).
//!     3. Encodes numeric IPv4 dotted-quad literals (16-byte `SOCKADDR_IN`),
//!        numeric IPv6 literals with optional decimal `%scope_id` (28-byte
//!        Win64 `SOCKADDR_IN6`: `AF_INET6 = 23`, network-order `snmptrap/udp`
//!        port, zero `sin6_flowinfo`, 16-byte `sin6_addr`, little-endian
//!        `sin6_scope_id`), guest-local `C:\Windows\System32\drivers\etc\hosts`
//!        mappings, and RFC 6761 `"localhost"` (`127.0.0.1`). The UDP trap port
//!        checks guest-local `C:\Windows\System32\drivers\etc\services` for
//!        `snmptrap`/`udp` (non-symlink regular file only) and falls back to
//!        `DEFAULT_SNMPTRAP_PORT_UDP` (`162`).
//!
//! - **Withheld (8 exports — remain Wine 12 stub thunks)**:
//!   `SnmpSvcDecodeMessage`, `SnmpSvcEncodeMessage`,
//!   `SnmpSvcGenerateAuthFailTrap`, `SnmpSvcGenerateColdStartTrap`,
//!   `SnmpSvcGenerateLinkDownTrap`, `SnmpSvcGenerateLinkUpTrap`,
//!   `SnmpSvcGenerateWarmStartTrap`, and `SnmpSvcReleaseMessage`.
//!   None of these 8 legacy Windows NT 4.0 internal SNMP service exports appear
//!   in the 38-export retail x64 `snmpapi.dll` table, none have a Microsoft
//!   public SDK header or verified Win64 ABI, and trap generation targets the
//!   SNMP service/network stack.
//!
//! # Scope and limits
//! - Strictly offline and guest-local: never invokes host DNS, host network
//!   resolvers (`libc::getaddrinfo`), host `/etc/hosts`, or host
//!   `/etc/services`. Non-local hostnames return `FALSE` without modifying
//!   `addrEncoding`.
//! - Never follows symlinks when reading guest `drivers\etc\{hosts,services}`
//!   and bounds file reads to 256 KiB.
//! - Uses checked, unaligned, page-aware guest memory reads/writes so invalid,
//!   read-only, or guard-page-truncated buffers return `FALSE` without faulting
//!   or partially modifying output.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::guest::{ansi, write};
use crate::types::{BOOL, FALSE, LPCSTR, TRUE};
use std::fs::OpenOptions;
use std::io::Read;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::os::unix::fs::OpenOptionsExt;

const AF_INET: u16 = 2;
const AF_IPX: u16 = 6;
const AF_INET6: u16 = 23;

const DEFAULT_SNMPTRAP_PORT_UDP: u16 = 162; // 0x00a2 (retail 0x180002287/22e7/237e)
const DEFAULT_SNMPTRAP_PORT_IPX: u16 = 0x9010; // 36880 (retail 0x18000223c)

const SOCKADDR_IPX_SIZE: usize = 14;
const SOCKADDR_IN_SIZE: usize = 16;
const SOCKADDR_IN6_SIZE: usize = 28;

const MAX_ADDR_TEXT_LEN: usize = 1024;
const MAX_ETC_FILE_BYTES: usize = 256 * 1024;

const GUEST_SERVICES_PATH: &str = r"C:\Windows\System32\drivers\etc\services";
const GUEST_HOSTS_PATH: &str = r"C:\Windows\System32\drivers\etc\hosts";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParsedIp {
    V4(Ipv4Addr),
    V6(Ipv6Addr, u32),
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'F' => Some(b - b'A' + 10),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

fn decode_hex_bytes<const N: usize>(src: &[u8]) -> Option<[u8; N]> {
    if src.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    for i in 0..N {
        let hi = hex_nibble(src[i * 2])?;
        let lo = hex_nibble(src[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

/// Parses retail `SnmpSvcAddrIsIpx` (RVA `0x20f0`) syntax:
/// - 12 ASCII hex digits -> `(net = [0; 4], node = 6 bytes)`
/// - 8 ASCII hex digits + `'.'` + 12 ASCII hex digits -> `(net = 4 bytes, node = 6 bytes)`
fn parse_ipx_addr(raw: &[u8]) -> Option<([u8; 4], [u8; 6])> {
    if raw.len() == 12 {
        let node = decode_hex_bytes::<6>(raw)?;
        Some(([0u8; 4], node))
    } else if raw.len() == 21 && raw[8] == b'.' {
        let net = decode_hex_bytes::<4>(&raw[0..8])?;
        let node = decode_hex_bytes::<6>(&raw[9..21])?;
        Some((net, node))
    } else {
        None
    }
}

fn parse_ip_literal(text: &str) -> Option<ParsedIp> {
    if let Ok(v4) = text.parse::<Ipv4Addr>() {
        return Some(ParsedIp::V4(v4));
    }
    if let Some((addr_part, scope_part)) = text.split_once('%') {
        if scope_part.is_empty() || !scope_part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let v6 = addr_part.parse::<Ipv6Addr>().ok()?;
        let scope_id = scope_part.parse::<u32>().ok()?;
        return Some(ParsedIp::V6(v6, scope_id));
    }
    if let Ok(v6) = text.parse::<Ipv6Addr>() {
        return Some(ParsedIp::V6(v6, 0));
    }
    None
}

fn read_guest_etc_text(win_path: &str) -> Option<String> {
    let host_path = crate::path::to_host(win_path)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(host_path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_ETC_FILE_BYTES as u64 {
        return None;
    }
    let mut buf = Vec::new();
    file.take(MAX_ETC_FILE_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > MAX_ETC_FILE_BYTES {
        return None;
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn resolve_snmptrap_udp_port() -> u16 {
    let Some(contents) = read_guest_etc_text(GUEST_SERVICES_PATH) else {
        return DEFAULT_SNMPTRAP_PORT_UDP;
    };
    for line in contents.lines() {
        let active = line.split('#').next().unwrap_or("");
        let mut parts = active.split_ascii_whitespace();
        let Some(primary) = parts.next() else {
            continue;
        };
        let Some(port_proto) = parts.next() else {
            continue;
        };
        let Some((port_str, proto)) = port_proto.split_once('/') else {
            continue;
        };
        if !proto.eq_ignore_ascii_case("udp") {
            continue;
        }
        let Ok(port) = port_str.parse::<u16>() else {
            continue;
        };
        if port == 0 {
            continue;
        }
        if primary.eq_ignore_ascii_case("snmptrap")
            || parts.any(|alias| alias.eq_ignore_ascii_case("snmptrap"))
        {
            return port;
        }
    }
    DEFAULT_SNMPTRAP_PORT_UDP
}

fn resolve_guest_host(hostname: &str) -> Option<ParsedIp> {
    let contents = read_guest_etc_text(GUEST_HOSTS_PATH)?;
    for line in contents.lines() {
        let active = line.split('#').next().unwrap_or("");
        let mut parts = active.split_ascii_whitespace();
        let Some(ip_tok) = parts.next() else {
            continue;
        };
        if parts.any(|alias| alias.eq_ignore_ascii_case(hostname)) {
            if let Some(ip) = parse_ip_literal(ip_tok) {
                return Some(ip);
            }
        }
    }
    None
}

fn encode_sockaddr_ipx(net: [u8; 4], node: [u8; 6]) -> [u8; SOCKADDR_IPX_SIZE] {
    let mut out = [0u8; SOCKADDR_IPX_SIZE];
    out[0..2].copy_from_slice(&AF_IPX.to_le_bytes());
    out[2..6].copy_from_slice(&net);
    out[6..12].copy_from_slice(&node);
    out[12..14].copy_from_slice(&DEFAULT_SNMPTRAP_PORT_IPX.to_be_bytes());
    out
}

fn encode_sockaddr_in(ip: Ipv4Addr, port: u16) -> [u8; SOCKADDR_IN_SIZE] {
    let mut out = [0u8; SOCKADDR_IN_SIZE];
    out[0..2].copy_from_slice(&AF_INET.to_le_bytes());
    out[2..4].copy_from_slice(&port.to_be_bytes());
    out[4..8].copy_from_slice(&ip.octets());
    out
}

fn encode_sockaddr_in6(ip: Ipv6Addr, port: u16, scope_id: u32) -> [u8; SOCKADDR_IN6_SIZE] {
    let mut out = [0u8; SOCKADDR_IN6_SIZE];
    out[0..2].copy_from_slice(&AF_INET6.to_le_bytes());
    out[2..4].copy_from_slice(&port.to_be_bytes());
    out[8..24].copy_from_slice(&ip.octets());
    out[24..28].copy_from_slice(&scope_id.to_le_bytes());
    out
}

unsafe fn write_ip_sockaddr(addr_encoding: *mut u8, ip: ParsedIp) -> BOOL {
    let port = resolve_snmptrap_udp_port();
    let res = match ip {
        ParsedIp::V4(v4) => {
            let encoded = encode_sockaddr_in(v4, port);
            write(addr_encoding, &encoded)
        }
        ParsedIp::V6(v6, scope_id) => {
            let encoded = encode_sockaddr_in6(v6, port, scope_id);
            write(addr_encoding, &encoded)
        }
    };
    if res.is_ok() {
        TRUE
    } else {
        FALSE
    }
}

/// Retail `snmpapi.dll` ordinal `#2` (`SnmpSvcAddrToSocket`, RVA `0x21d0`).
///
/// Converts a guest-local IPX, IPv4, broadcast, IPv6, guest-`hosts`, or
/// `localhost` address string into its `SOCKADDR_IPX` (14B), `SOCKADDR_IN`
/// (16B), or `SOCKADDR_IN6` (28B) socket encoding populated with the SNMP trap
/// port (`0x9010` for IPX, guest `snmptrap/udp` or `162` for IPv4/IPv6).
pub unsafe extern "win64" fn SnmpSvcAddrToSocket(
    addr_text: LPCSTR,
    addr_encoding: *mut u8,
) -> BOOL {
    if addr_text.is_null() || addr_encoding.is_null() {
        return FALSE;
    }
    let Ok(raw) = ansi(addr_text, MAX_ADDR_TEXT_LEN) else {
        return FALSE;
    };
    if raw.is_empty() {
        return FALSE;
    }
    let Ok(text) = std::str::from_utf8(&raw) else {
        return FALSE;
    };

    if let Some((net, node)) = parse_ipx_addr(&raw) {
        if let Some(ip) = resolve_guest_host(text) {
            return write_ip_sockaddr(addr_encoding, ip);
        }
        let encoded = encode_sockaddr_ipx(net, node);
        return if write(addr_encoding, &encoded).is_ok() {
            TRUE
        } else {
            FALSE
        };
    }

    if raw == b"255.255.255.255" {
        return write_ip_sockaddr(addr_encoding, ParsedIp::V4(Ipv4Addr::BROADCAST));
    }

    let Some(ip) = parse_ip_literal(text)
        .or_else(|| resolve_guest_host(text))
        .or_else(|| {
            text.eq_ignore_ascii_case("localhost")
                .then_some(ParsedIp::V4(Ipv4Addr::LOCALHOST))
        })
    else {
        return FALSE;
    };
    write_ip_sockaddr(addr_encoding, ip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::teb::{last_error, set_last_error};
    use std::ptr::{null, null_mut};

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    #[test]
    fn retail_snmpapi_export_binds_and_withheld_stay_wine_stubs() {
        let expected: unsafe extern "win64" fn(LPCSTR, *mut u8) -> BOOL = SnmpSvcAddrToSocket;
        let ptr = crate::lookup("snmpapi.dll", "SnmpSvcAddrToSocket")
            .expect("snmpapi.dll!SnmpSvcAddrToSocket export");
        assert_eq!(ptr, expected as *const ());
        assert!(
            !crate::is_wine_stub(ptr),
            "SnmpSvcAddrToSocket must not be a wine stub"
        );

        for withheld in [
            "SnmpSvcDecodeMessage",
            "SnmpSvcEncodeMessage",
            "SnmpSvcGenerateAuthFailTrap",
            "SnmpSvcGenerateColdStartTrap",
            "SnmpSvcGenerateLinkDownTrap",
            "SnmpSvcGenerateLinkUpTrap",
            "SnmpSvcGenerateWarmStartTrap",
            "SnmpSvcReleaseMessage",
        ] {
            let stub_ptr = crate::lookup("snmpapi.dll", withheld).expect(withheld);
            assert!(
                crate::is_wine_stub(stub_ptr),
                "{withheld} must remain a wine stub"
            );
        }
    }

    #[test]
    fn ipx_ipv4_broadcast_ipv6_and_localhost_encodings_with_unaligned_buffers() {
        let _etc = crate::path::tests::temp_mount(r"C:\Windows\System32\drivers\etc");

        unsafe {
            // 1. 12-hex IPX (unaligned input + unaligned output, guard bytes checked).
            let mut in_raw = [0x77u8; 64];
            let s1 = b"aAbBcCdDeEfF\0";
            in_raw[1..1 + s1.len()].copy_from_slice(s1);
            let mut out_raw = [0xA5u8; 40];
            assert_eq!(
                SnmpSvcAddrToSocket(in_raw.as_ptr().add(1), out_raw.as_mut_ptr().add(1)),
                TRUE
            );
            assert_eq!(out_raw[0], 0xA5);
            assert_eq!(
                &out_raw[1..15],
                &[
                    0x06, 0x00, // AF_IPX
                    0x00, 0x00, 0x00, 0x00, // netnum
                    0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, // nodenum
                    0x90, 0x10, // htons(0x9010)
                ]
            );
            assert_eq!(out_raw[15], 0xA5);

            // 2. 8-hex.12-hex IPX.
            let s2 = b"01020304.fFeEdDcCbBaA\0";
            in_raw[3..3 + s2.len()].copy_from_slice(s2);
            out_raw.fill(0xA5);
            assert_eq!(
                SnmpSvcAddrToSocket(in_raw.as_ptr().add(3), out_raw.as_mut_ptr().add(3)),
                TRUE
            );
            assert_eq!(out_raw[2], 0xA5);
            assert_eq!(
                &out_raw[3..17],
                &[
                    0x06, 0x00, // AF_IPX
                    0x01, 0x02, 0x03, 0x04, // netnum
                    0xFF, 0xEE, 0xDD, 0xCC, 0xBB, 0xAA, // nodenum
                    0x90, 0x10, // htons(0x9010)
                ]
            );
            assert_eq!(out_raw[17], 0xA5);

            // 3. Broadcast 255.255.255.255.
            let s3 = b"255.255.255.255\0";
            in_raw[1..1 + s3.len()].copy_from_slice(s3);
            out_raw.fill(0xA5);
            assert_eq!(
                SnmpSvcAddrToSocket(in_raw.as_ptr().add(1), out_raw.as_mut_ptr().add(1)),
                TRUE
            );
            assert_eq!(out_raw[0], 0xA5);
            assert_eq!(
                &out_raw[1..17],
                &[
                    0x02, 0x00, // AF_INET
                    0x00, 0xA2, // htons(162)
                    255, 255, 255, 255, // INADDR_BROADCAST
                    0, 0, 0, 0, 0, 0, 0, 0,
                ]
            );
            assert_eq!(out_raw[17], 0xA5);

            // 4. Dotted-quad IPv4.
            let s4 = b"192.0.2.42\0";
            in_raw[1..1 + s4.len()].copy_from_slice(s4);
            out_raw.fill(0xA5);
            assert_eq!(
                SnmpSvcAddrToSocket(in_raw.as_ptr().add(1), out_raw.as_mut_ptr().add(1)),
                TRUE
            );
            assert_eq!(
                &out_raw[1..17],
                &[
                    0x02, 0x00, // AF_INET
                    0x00, 0xA2, // htons(162)
                    192, 0, 2, 42, // sin_addr
                    0, 0, 0, 0, 0, 0, 0, 0,
                ]
            );
            assert_eq!(out_raw[17], 0xA5);

            // 5. Built-in guest-local localhost (case-insensitive).
            let s5 = b"LOCALHOST\0";
            out_raw.fill(0xA5);
            assert_eq!(
                SnmpSvcAddrToSocket(s5.as_ptr(), out_raw.as_mut_ptr().add(1)),
                TRUE
            );
            assert_eq!(
                &out_raw[1..17],
                &[
                    0x02, 0x00, // AF_INET
                    0x00, 0xA2, // htons(162)
                    127, 0, 0, 1, // loopback
                    0, 0, 0, 0, 0, 0, 0, 0,
                ]
            );
            assert_eq!(out_raw[17], 0xA5);

            // 6. IPv6 with numeric scope id (28-byte SOCKADDR_IN6, odd-byte aligned).
            let s6 = b"fe80::1%7\0";
            in_raw[1..1 + s6.len()].copy_from_slice(s6);
            out_raw.fill(0xA5);
            assert_eq!(
                SnmpSvcAddrToSocket(in_raw.as_ptr().add(1), out_raw.as_mut_ptr().add(1)),
                TRUE
            );
            assert_eq!(out_raw[0], 0xA5);
            assert_eq!(
                &out_raw[1..29],
                &[
                    0x17, 0x00, // AF_INET6 (23)
                    0x00, 0xA2, // htons(162)
                    0, 0, 0, 0, // sin6_flowinfo
                    0xFE, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, // sin6_addr
                    0x07, 0x00, 0x00, 0x00, // sin6_scope_id = 7
                ]
            );
            assert_eq!(out_raw[29], 0xA5);
        }
    }

    #[test]
    fn guest_etc_services_and_hosts_isolated_mount_and_symlink_rejection() {
        let etc = crate::path::tests::temp_mount(r"C:\Windows\System32\drivers\etc");
        std::fs::write(
            etc.root.join("services"),
            "# comment\nsnmptrap 1162/tcp\ncustomtrap 2162/udp snmptrap # trap alias\n",
        )
        .unwrap();
        std::fs::write(
            etc.root.join("hosts"),
            "# guest hosts\n192.0.2.77 snmp-agent.local\n2001:db8::99 snmp6.local\n192.0.2.88 deadbeefcafe\n",
        )
        .unwrap();

        unsafe {
            // Custom UDP port 2162 (0x0872) applies to IPv4, IPv6, and hosts entries.
            let mut out = [0u8; 28];
            assert_eq!(
                SnmpSvcAddrToSocket(b"snmp-agent.local\0".as_ptr(), out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(
                &out[0..16],
                &[
                    0x02, 0x00, // AF_INET
                    0x08, 0x72, // htons(2162)
                    192, 0, 2, 77, // guest hosts IPv4
                    0, 0, 0, 0, 0, 0, 0, 0,
                ]
            );

            out.fill(0);
            assert_eq!(
                SnmpSvcAddrToSocket(b"SNMP6.LOCAL\0".as_ptr(), out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(&out[0..4], &[0x17, 0x00, 0x08, 0x72]);
            assert_eq!(
                &out[8..24],
                &[0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x99]
            );

            // Retail precedence: 12-hex string matched in guest hosts resolves as IP, not IPX.
            out.fill(0);
            assert_eq!(
                SnmpSvcAddrToSocket(b"deadbeefcafe\0".as_ptr(), out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(&out[0..8], &[0x02, 0x00, 0x08, 0x72, 192, 0, 2, 88]);

            // Unlisted 12-hex string still encodes IPX with fixed 0x9010 socket.
            out.fill(0);
            assert_eq!(
                SnmpSvcAddrToSocket(b"001122334455\0".as_ptr(), out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(
                &out[0..14],
                &[0x06, 0x00, 0, 0, 0, 0, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x90, 0x10]
            );

            // Symlinks in guest etc must not be followed (falls back to default port 162).
            #[cfg(unix)]
            {
                let alt = etc.root.join("real_services");
                std::fs::write(&alt, "snmptrap 3162/udp\n").unwrap();
                std::fs::remove_file(etc.root.join("services")).unwrap();
                std::os::unix::fs::symlink(&alt, etc.root.join("services")).unwrap();
                out.fill(0);
                assert_eq!(
                    SnmpSvcAddrToSocket(b"127.0.0.1\0".as_ptr(), out.as_mut_ptr()),
                    TRUE
                );
                assert_eq!(&out[2..4], &DEFAULT_SNMPTRAP_PORT_UDP.to_be_bytes());
            }
        }
    }

    #[test]
    fn invalid_inputs_and_page_boundary_protections_preserve_output_and_last_error() {
        let _etc = crate::path::tests::temp_mount(r"C:\Windows\System32\drivers\etc");

        unsafe {
            let mut out = [0x5Au8; 32];
            set_last_error(0x1357_2468);

            assert_eq!(SnmpSvcAddrToSocket(null(), out.as_mut_ptr()), FALSE);
            assert_eq!(
                SnmpSvcAddrToSocket(b"127.0.0.1\0".as_ptr(), null_mut()),
                FALSE
            );

            for bad in [
                b"\0".as_slice(),
                b"00112233445\0".as_slice(),
                b"0011223344556\0".as_slice(),
                b"00112233445g\0".as_slice(),
                b"01020304-aabbccddeeff\0".as_slice(),
                b"0102030.aabbccddeeff\0".as_slice(),
                b"256.0.0.1\0".as_slice(),
                b"1.2.3.4.5\0".as_slice(),
                b"255.255.255.255.1\0".as_slice(),
                b"[::1]\0".as_slice(),
                b"fe80::1%\0".as_slice(),
                b"fe80::1%eth0\0".as_slice(),
                b"no-such-host.example.invalid\0".as_slice(),
            ] {
                out.fill(0x5A);
                assert_eq!(SnmpSvcAddrToSocket(bad.as_ptr(), out.as_mut_ptr()), FALSE);
                assert!(out.iter().all(|&b| b == 0x5A));
            }
            assert_eq!(last_error(), 0x1357_2468);

            // Read-only output page must fail cleanly without faulting.
            let ro = VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
            assert!(!ro.is_null());
            assert_eq!(
                SnmpSvcAddrToSocket(b"127.0.0.1\0".as_ptr(), ro.cast()),
                FALSE
            );
            assert_eq!(VirtualFree(ro, 0, MEM_RELEASE), TRUE);

            // Two-page [RW | NOACCESS] boundary tests exact required struct sizes (14, 16, 28).
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let pair = VirtualAlloc(
                null_mut(),
                2 * page,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pair.is_null());
            let guard = pair.add(page);
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(guard.cast(), page, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );

            // Unreadable input string at PAGE_NOACCESS fails cleanly.
            assert_eq!(SnmpSvcAddrToSocket(guard, pair), FALSE);

            // 16 bytes before guard: IPv4 succeeds, IPv6 (28B) fails without clobbering.
            let tail16 = guard.sub(16);
            std::ptr::write_bytes(tail16, 0xC3, 16);
            assert_eq!(SnmpSvcAddrToSocket(b"::1\0".as_ptr(), tail16), FALSE);
            assert_eq!(std::slice::from_raw_parts(tail16, 16), &[0xC3; 16]);
            assert_eq!(SnmpSvcAddrToSocket(b"192.0.2.1\0".as_ptr(), tail16), TRUE);
            assert_eq!(
                std::slice::from_raw_parts(tail16, 8),
                &[2, 0, 0, 0xA2, 192, 0, 2, 1]
            );

            // 14 bytes before guard: IPX succeeds, IPv4 (16B) fails without clobbering.
            let tail14 = guard.sub(14);
            std::ptr::write_bytes(tail14, 0xD4, 14);
            assert_eq!(SnmpSvcAddrToSocket(b"192.0.2.1\0".as_ptr(), tail14), FALSE);
            assert_eq!(std::slice::from_raw_parts(tail14, 14), &[0xD4; 14]);
            assert_eq!(
                SnmpSvcAddrToSocket(b"01020304.aabbccddeeff\0".as_ptr(), tail14),
                TRUE
            );
            assert_eq!(
                std::slice::from_raw_parts(tail14, 14),
                &[6, 0, 1, 2, 3, 4, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x90, 0x10]
            );

            // 13 bytes before guard: even IPX (14B) fails without clobbering.
            let tail13 = guard.sub(13);
            std::ptr::write_bytes(tail13, 0xE5, 13);
            assert_eq!(
                SnmpSvcAddrToSocket(b"001122334455\0".as_ptr(), tail13),
                FALSE
            );
            assert_eq!(std::slice::from_raw_parts(tail13, 13), &[0xE5; 13]);

            assert_eq!(VirtualFree(pair.cast(), 0, MEM_RELEASE), TRUE);
        }
    }
}
