//! Local endpoint-mapper towers. Encoding a transport never opens a connection.
//!
//! Adapted from Wine 12.0-rc2 dlls/rpcrt4/rpc_epmap.c, rpc_transport.c,
//! epm_towers.h, tests/rpc.c and include/wine/epm.idl.
//! Copyright 2001 Ove Kåven, TransGaming Technologies, 2002 Greg Turner,
//! 2003 Mike Hearn, 2004 Filip Navara, 2006 Mike McCormack and Damjan Jovanovic,
//! 2006, 2008-2009 Robert Shearman (for CodeWeavers).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    accessible, binding, put, readable_slot, writable_slot, I_RpcAllocate, I_RpcFree, INVALID_ARG, OK, STRING_TOO_LONG,
};
use crate::kernel32::memory::inaccessible;
use std::net::Ipv4Addr;
use std::ptr;

const INVALID_RPC_PROTSEQ: i32 = 1704;
const OUT_OF_RESOURCES: i32 = 1721;
const EPT_NOT_REGISTERED: i32 = 1753;

const TCP: u8 = 0x07;
const IP: u8 = 0x09;
const NCACN: u8 = 0x0b;
const NCALRPC: u8 = 0x0c;
const UUID: u8 = 0x0d;
const SMB: u8 = 0x0f;
const PIPE: u8 = 0x10;
const NETBIOS: u8 = 0x11;
const HTTP: u8 = 0x1f;

type SyntaxId = [u8; 20]; // GUID followed by two little-endian version words.

// Floor count, two UUID floors and up to three transport floors. Each
// transport floor has a one-byte key and a USHORT-sized value.
const MAX_TOWER: usize = 2 + 2 * 25 + 3 * (5 + u16::MAX as usize);

fn floor(out: &mut Vec<u8>, protocol: u8, value: &[u8]) -> Result<(), i32> {
    let count = u16::try_from(value.len()).map_err(|_| STRING_TOO_LONG)?;
    out.extend_from_slice(&[1, 0, protocol]);
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(value);
    Ok(())
}

unsafe fn string_floor(out: &mut Vec<u8>, protocol: u8, input: *const u8) -> Result<(), i32> {
    let mut text = binding::bounded(input, u16::MAX as usize)?;
    text.push(0);
    floor(out, protocol, &text)
}

// The reference uses AI_NUMERICHOST with an IPv4 wildcard fallback.
// Reuse the local numeric parser, including its legacy IPv4 forms, and
// require that it consumed the entire input. Never resolve hostnames.
unsafe fn ipv4(address: *const u8, has_service: bool) -> Result<[u8; 4], i32> {
    if address.is_null() && has_service {
        return Ok(Ipv4Addr::LOCALHOST.octets());
    }
    let mut text = binding::component(address)?;
    text.push(0);
    let mut end = ptr::null();
    let mut octets = [0; 4];
    let status = crate::ntdll::RtlIpv4StringToAddressA(text.as_ptr(), 0, &mut end, &mut octets);
    if status != 0 || end != text.as_ptr().add(text.len() - 1) {
        return Ok(Ipv4Addr::UNSPECIFIED.octets());
    }
    Ok(octets)
}

unsafe fn encode(
    object: SyntaxId,
    syntax: SyntaxId,
    protseq: *const u8,
    endpoint: *const u8,
    address: *const u8,
) -> Result<Vec<u8>, i32> {
    // Wine declares five floors even for ncalrpc, which omits the address.
    let mut out = Vec::with_capacity(80);
    out.extend_from_slice(&5u16.to_le_bytes());
    for id in [object, syntax] {
        out.extend_from_slice(&[19, 0, UUID]);
        out.extend_from_slice(&id[..18]);
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&id[18..]);
    }
    match binding::component(protseq)?.as_slice() {
        b"ncacn_np" => {
            floor(&mut out, NCACN, &[])?;
            string_floor(&mut out, SMB, endpoint)?;
            string_floor(&mut out, NETBIOS, address)?;
        }
        b"ncalrpc" => {
            if endpoint.is_null() {
                return Err(INVALID_ARG);
            }
            floor(&mut out, NCALRPC, &[])?;
            string_floor(&mut out, PIPE, endpoint)?;
        }
        name @ (b"ncacn_ip_tcp" | b"ncacn_http") => {
            let protocol = if name == b"ncacn_ip_tcp" { TCP } else { HTTP };
            // Only numeric services can be encoded without a service lookup.
            let service = binding::component(endpoint)?;
            let port = if service.is_empty() {
                0
            } else {
                std::str::from_utf8(&service).ok().and_then(|s| s.parse::<u16>().ok()).ok_or(EPT_NOT_REGISTERED)?
            };
            floor(&mut out, NCACN, &[])?;
            floor(&mut out, protocol, &port.to_be_bytes())?;
            floor(&mut out, IP, &ipv4(address, !endpoint.is_null())?)?;
        }
        _ => return Err(INVALID_RPC_PROTSEQ),
    }
    Ok(out)
}

pub(super) unsafe fn construct(
    object: *const u8,
    syntax: *const u8,
    protseq: *const u8,
    endpoint: *const u8,
    address: *const u8,
    tower: *mut *mut u8,
) -> i32 {
    if !writable_slot(tower) {
        return INVALID_ARG;
    }
    tower.write_unaligned(ptr::null_mut());
    let object = object.cast::<SyntaxId>();
    let syntax = syntax.cast::<SyntaxId>();
    if !readable_slot(object) || !readable_slot(syntax) || protseq.is_null() {
        return INVALID_ARG;
    }
    let data = match encode(object.read_unaligned(), syntax.read_unaligned(), protseq, endpoint, address) {
        Ok(data) => data,
        Err(status) => return status,
    };
    // The packed USHORT lengths bound the complete payload by MAX_TOWER.
    let len = data.len() as u32;
    let block = I_RpcAllocate(4 + len).cast::<u8>();
    if block.is_null() {
        return OUT_OF_RESOURCES;
    }
    block.cast::<u32>().write_unaligned(len.to_le());
    ptr::copy_nonoverlapping(data.as_ptr(), block.add(4), data.len());
    tower.write_unaligned(block);
    OK
}

// Each floor is a pair of little-endian USHORT-counted byte strings.
fn field<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (count, bytes) = input.split_first_chunk::<2>()?;
    let (value, rest) = bytes.split_at_checked(u16::from_le_bytes(*count) as usize)?;
    *input = rest;
    Some(value)
}

fn read_id(input: &mut &[u8]) -> Option<SyntaxId> {
    let [UUID, major @ ..] = field(input)? else { return None };
    let minor = field(input)?;
    if major.len() != 18 || minor.len() != 2 {
        return None;
    }
    let mut id = [0; 20];
    id[..18].copy_from_slice(major);
    id[18..].copy_from_slice(minor);
    Some(id)
}

fn read_floor<'a>(input: &mut &'a [u8]) -> Option<(u8, &'a [u8])> {
    let &[protocol] = field(input)? else { return None };
    Some((protocol, field(input)?))
}

struct Decoded {
    object: SyntaxId,
    syntax: SyntaxId,
    protocol: &'static [u8],
    endpoint: Vec<u8>,
    address: Option<Vec<u8>>,
}

fn decode(bytes: &[u8]) -> Option<Decoded> {
    // Like Wine, follow the actual protocol pair instead of the advisory
    // floor count. MS RPC can include a version in the protocol value.
    let mut input = bytes.get(2..)?;
    let object = read_id(&mut input)?;
    let syntax = read_id(&mut input)?;
    let (family, _) = read_floor(&mut input)?;
    let (transport, end) = read_floor(&mut input)?;
    let (protocol, endpoint, address): (&[u8], _, _) = match (family, transport) {
        (NCALRPC, PIPE) => (b"ncalrpc", end.strip_suffix(&[0])?.to_vec(), None),
        (NCACN, SMB) => {
            let (NETBIOS, addr) = read_floor(&mut input)? else { return None };
            (b"ncacn_np", end.strip_suffix(&[0])?.to_vec(), Some(addr.strip_suffix(&[0])?.to_vec()))
        }
        (NCACN, TCP | HTTP) => {
            let (IP, addr) = read_floor(&mut input)? else { return None };
            let port = u16::from_be_bytes(end.try_into().ok()?);
            let host = Ipv4Addr::from_octets(addr.try_into().ok()?);
            let name: &[u8] = if transport == TCP { b"ncacn_ip_tcp" } else { b"ncacn_http" };
            (name, port.to_string().into_bytes(), Some(host.to_string().into_bytes()))
        }
        _ => return None,
    };
    Some(Decoded { object, syntax, protocol, endpoint, address })
}

unsafe fn read_tower(tower: *const u8) -> Result<Decoded, i32> {
    if !readable_slot(tower.cast::<u32>()) {
        return Err(INVALID_ARG);
    }
    // A caller may pass its own buffer. When the RPC heap owns it, also
    // enforce the allocation size even if the following page is readable.
    let size = crate::heap::size(tower.cast_mut().cast()).unwrap_or(usize::MAX);
    if size < 4 {
        return Err(EPT_NOT_REGISTERED);
    }
    let len = u32::from_le(tower.cast::<u32>().read_unaligned()) as usize;
    if len > MAX_TOWER || len > size - 4 {
        return Err(EPT_NOT_REGISTERED);
    }
    let start = tower.add(4);
    if inaccessible(start as usize, len, false).is_some() {
        return Err(INVALID_ARG);
    }
    decode(std::slice::from_raw_parts(start, len)).ok_or(EPT_NOT_REGISTERED)
}

pub(super) unsafe fn explode(
    tower: *const u8,
    object: *mut u8,
    syntax: *mut u8,
    protseq: *mut *mut u8,
    endpoint: *mut *mut u8,
    address: *mut *mut u8,
) -> i32 {
    let slots = [protseq, endpoint, address];
    // Reject overlapping outputs before publishing separately owned blocks.
    let ranges = [
        (object as usize, size_of::<SyntaxId>()),
        (syntax as usize, size_of::<SyntaxId>()),
        (protseq as usize, size_of::<*mut u8>()),
        (endpoint as usize, size_of::<*mut u8>()),
        (address as usize, size_of::<*mut u8>()),
    ];
    for (i, &(base, len)) in ranges.iter().enumerate() {
        if base == 0 {
            continue;
        }
        // accessible rejects address overflow before the overlap check.
        if !accessible(base, len, true) {
            return INVALID_ARG;
        }
        if ranges[..i].iter().any(|&(other, size)| other != 0 && base < other + size && other < base + len) {
            return INVALID_ARG;
        }
    }
    for slot in slots {
        if !slot.is_null() {
            slot.write_unaligned(ptr::null_mut());
        }
    }
    let decoded = match read_tower(tower) {
        Ok(decoded) => decoded,
        Err(status) => return status,
    };
    let values = [Some(decoded.protocol), Some(decoded.endpoint.as_slice()), decoded.address.as_deref()];
    let mut allocated = [ptr::null_mut(); 3];
    for (i, value) in values.into_iter().enumerate() {
        if let Some(value) = value {
            if !slots[i].is_null() && put(&mut allocated[i], value) != OK {
                for item in allocated {
                    I_RpcFree(item.cast());
                }
                return OUT_OF_RESOURCES;
            }
        }
    }
    for (slot, item) in slots.into_iter().zip(allocated) {
        if !slot.is_null() {
            slot.write_unaligned(item);
        }
    }
    // TowerExplode in rpc_epmap.c only copies the identifiers as a pair.
    if !object.is_null() && !syntax.is_null() {
        object.cast::<SyntaxId>().write_unaligned(decoded.object);
        syntax.cast::<SyntaxId>().write_unaligned(decoded.syntax);
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::super::{TowerConstruct, TowerExplode};
    use super::*;
    use std::ptr::{null, null_mut};

    const MAPI: SyntaxId =
        [0x00, 0xdb, 0xf1, 0xa4, 0x47, 0xca, 0x67, 0x10, 0xb3, 0x1f, 0, 0xdd, 1, 6, 0x62, 0xda, 0, 0, 0, 0];
    const NDR: SyntaxId =
        [4, 0x5d, 0x88, 0x8a, 0xeb, 0x1c, 0xc9, 0x11, 0x9f, 0xe8, 8, 0, 0x2b, 0x10, 0x48, 0x60, 2, 0, 0, 0];
    // Wine tests/rpc.c, tower_data_tcp_ip2, including twr_t's length prefix.
    const TCP_TOWER: [u8; 77] = [
        73, 0, 0, 0, 5, 0, 19, 0, 13, 0, 0xdb, 0xf1, 0xa4, 0x47, 0xca, 0x67, 0x10, 0xb3, 0x1f, 0, 0xdd, 1, 6, 0x62,
        0xda, 0, 0, 2, 0, 0, 0, 19, 0, 13, 4, 0x5d, 0x88, 0x8a, 0xeb, 0x1c, 0xc9, 0x11, 0x9f, 0xe8, 8, 0, 0x2b, 0x10,
        0x48, 0x60, 2, 0, 2, 0, 0, 0, 1, 0, 11, 0, 0, 1, 0, 7, 2, 0, 0, 135, 1, 0, 9, 4, 0, 10, 0, 0, 1,
    ];

    #[test]
    fn registration_has_six_pointer_arguments_and_rpc_status() {
        let build: unsafe extern "win64" fn(
            *const u8,
            *const u8,
            *const u8,
            *const u8,
            *const u8,
            *mut *mut u8,
        ) -> i32 = TowerConstruct;
        let parse: unsafe extern "win64" fn(
            *const u8,
            *mut u8,
            *mut u8,
            *mut *mut u8,
            *mut *mut u8,
            *mut *mut u8,
        ) -> i32 = TowerExplode;
        assert_eq!(crate::lookup("rpcrt4.dll", "TowerConstruct"), Some(build as *const ()));
        assert_eq!(crate::lookup("rpcrt4.dll", "TowerExplode"), Some(parse as *const ()));
    }

    unsafe fn check_string(value: *mut u8, expected: &[u8]) {
        assert!(!value.is_null());
        assert!(crate::heap::size(value.cast()).is_some_and(|n| n >= expected.len()));
        assert_eq!(std::slice::from_raw_parts(value, expected.len()), expected);
        I_RpcFree(value.cast());
    }

    #[test]
    fn tcp_wire_vectors_and_unaligned_outputs() {
        unsafe {
            let mut ids = [0xbau8; 42];
            ids[1..21].copy_from_slice(&MAPI);
            ids[21..41].copy_from_slice(&NDR);
            let mut slots = [0xeau8; 26];
            let out = slots.as_mut_ptr().add(1).cast::<*mut u8>();
            let obj = ids.as_mut_ptr().add(1);
            let syn = obj.add(20);
            assert_eq!(
                TowerConstruct(obj, syn, b"ncacn_ip_tcp\0".as_ptr(), b"135\0".as_ptr(), b"10.0.0.1\0".as_ptr(), out),
                OK
            );
            let tower = out.read_unaligned();
            assert_eq!(crate::heap::size(tower.cast()), Some(TCP_TOWER.len()));
            assert_eq!(std::slice::from_raw_parts(tower, TCP_TOWER.len()), &TCP_TOWER);
            assert_eq!(TowerExplode(tower, null_mut(), null_mut(), null_mut(), null_mut(), null_mut()), OK);
            I_RpcFree(tower.cast());

            // MS RPC's tower_data_tcp_ip1 carries a two-byte protocol value.
            let mut ms = vec![0xff];
            ms.extend_from_slice(&TCP_TOWER);
            ms[1] = 75;
            ms[60] = 2;
            ms.splice(62..62, [0, 0]);
            ptr::write_bytes(obj, 0xba, 40);
            let input = ms.as_ptr().add(1);
            assert_eq!(TowerExplode(input, obj, null_mut(), null_mut(), null_mut(), null_mut()), OK);
            assert_eq!(obj.cast::<SyntaxId>().read_unaligned(), [0xba; 20]);
            assert_eq!(TowerExplode(input, obj, syn, out, out.add(1), out.add(2)), OK);
            assert_eq!(obj.cast::<SyntaxId>().read_unaligned(), MAPI);
            assert_eq!(syn.cast::<SyntaxId>().read_unaligned(), NDR);
            check_string(out.read_unaligned(), b"ncacn_ip_tcp\0");
            check_string(out.add(1).read_unaligned(), b"135\0");
            check_string(out.add(2).read_unaligned(), b"10.0.0.1\0");
            assert_eq!((slots[0], slots[25]), (0xea, 0xea));
            assert_eq!((ids[0], ids[41]), (0xba, 0xba));
        }
    }

    #[test]
    fn transport_selection_preserves_counted_bytes_and_never_resolves_names() {
        unsafe {
            let mut id = MAPI;
            id[16..].copy_from_slice(&[0x12, 0x34, 0x56, 0x78]);
            let cases: &[(&[u8], &[u8], *const u8, u8, Option<&[u8]>)] = &[
                (b"ncacn_np\0", b"\\pipe\\test\xfe\0", null(), 15, Some(b"\0")),
                (b"ncacn_np\0", b"\0", b"\\\\HOST\0".as_ptr(), 15, Some(b"\\\\HOST\0")),
                (b"ncalrpc\0", b"service\0", b"ignored\0".as_ptr(), 16, None),
                (b"ncacn_http\0", b"65535\0", b"192.0.2.7\0".as_ptr(), 31, Some(b"192.0.2.7\0")),
                (b"ncacn_ip_tcp\0", b"135\0", b"localhost\0".as_ptr(), 7, Some(b"0.0.0.0\0")),
            ];
            for &(name, end, addr, tag, expected) in cases {
                let mut tower = null_mut();
                assert_eq!(
                    TowerConstruct(id.as_ptr(), NDR.as_ptr(), name.as_ptr(), end.as_ptr(), addr, &mut tower),
                    OK
                );
                assert!(!tower.is_null());
                assert_eq!(tower.add(63).read_unaligned(), tag);
                let mut a = [0; 20];
                let mut b = [0; 20];
                let mut outputs = [ptr::dangling_mut(); 3];
                let [protocol, endpoint, address] = &mut outputs;
                assert_eq!(TowerExplode(tower, a.as_mut_ptr(), b.as_mut_ptr(), protocol, endpoint, address), OK);
                I_RpcFree(tower.cast());
                assert_eq!((a, b), (id, NDR));
                check_string(outputs[0], name);
                check_string(outputs[1], end);
                if let Some(expected) = expected {
                    check_string(outputs[2], expected);
                } else {
                    assert!(outputs[2].is_null());
                }
            }
        }
    }

    #[test]
    fn rejects_invalid_transport_arguments_and_string_overflow() {
        unsafe {
            let id = MAPI.as_ptr();
            let tcp = b"ncacn_ip_tcp\0".as_ptr();
            let np = b"ncacn_np\0".as_ptr();
            let mut out = ptr::dangling_mut();
            assert_eq!(TowerConstruct(null(), id, tcp, null(), null(), &mut out), INVALID_ARG);
            assert!(out.is_null());
            assert_eq!(TowerConstruct(id, id, tcp, null(), null(), null_mut()), INVALID_ARG);
            let too_long = vec![b'x'; u16::MAX as usize];
            for (protocol, endpoint, status) in [
                (null(), null(), INVALID_ARG),
                (b"ncalrpc\0".as_ptr(), null(), INVALID_ARG),
                (b"ncadg_ip_udp\0".as_ptr(), null(), INVALID_RPC_PROTSEQ),
                (b"NCACN_NP\0".as_ptr(), null(), INVALID_RPC_PROTSEQ),
                (tcp, b"65536\0".as_ptr(), EPT_NOT_REGISTERED),
                (tcp, b"unknown-service\0".as_ptr(), EPT_NOT_REGISTERED),
                (np, too_long.as_ptr(), STRING_TOO_LONG),
                (np, usize::MAX as *const u8, INVALID_ARG),
            ] {
                out = ptr::dangling_mut();
                assert_eq!(TowerConstruct(id, id, protocol, endpoint, null(), &mut out), status);
                assert!(out.is_null());
            }
            let mut largest = too_long;
            *largest.last_mut().unwrap() = 0;
            assert_eq!(TowerConstruct(id, id, np, largest.as_ptr(), null(), &mut out), OK);
            let mut text = null_mut();
            assert_eq!(TowerExplode(out, null_mut(), null_mut(), null_mut(), &mut text, null_mut()), OK);
            check_string(text, &largest);
            I_RpcFree(out.cast());
        }
    }

    #[test]
    fn short_heap_inputs_and_outputs_are_bounded_even_on_readable_pages() {
        unsafe {
            let short = I_RpcAllocate(7).cast::<u8>();
            assert!(!short.is_null());
            short.cast::<[u8; 7]>().write_unaligned([b'x'; 7]);
            let mut output = ptr::dangling_mut();
            let mut syntax = [0xbbu8; 20];
            let id = MAPI.as_ptr();
            let np = b"ncacn_np\0".as_ptr();
            assert_eq!(TowerConstruct(short, id, np, null(), null(), &mut output), INVALID_ARG);
            assert!(output.is_null());
            assert_eq!(TowerConstruct(id, id, np, null(), null(), short.cast()), INVALID_ARG);
            assert_eq!(TowerConstruct(id, id, np, short, null(), &mut output), INVALID_ARG);
            assert!(output.is_null());
            let tower = TCP_TOWER.as_ptr();
            assert_eq!(
                TowerExplode(tower, short, syntax.as_mut_ptr(), null_mut(), null_mut(), null_mut()),
                INVALID_ARG
            );
            assert_eq!(TowerExplode(tower, null_mut(), null_mut(), short.cast(), null_mut(), null_mut()), INVALID_ARG);
            assert_eq!(syntax, [0xbb; 20]);
            assert_eq!(short.cast::<[u8; 7]>().read_unaligned(), [b'x'; 7]);
            I_RpcFree(short.cast());
        }
    }

    #[test]
    fn malformed_towers_clear_strings_without_publishing_partial_results() {
        unsafe {
            for end in 4..TCP_TOWER.len() {
                assert!(decode(&TCP_TOWER[4..end]).is_none());
            }
            for offset in [6, 8, 27, 31, 33, 52, 56, 58, 59, 61, 63, 64, 68, 70, 71] {
                let mut bad = TCP_TOWER;
                bad[offset] = 0xff;
                let mut obj = [0xcc; 20];
                let mut syn = [0xdd; 20];
                let mut slots = [ptr::dangling_mut(); 3];
                let [p, e, a] = &mut slots;
                assert_eq!(TowerExplode(bad.as_ptr(), obj.as_mut_ptr(), syn.as_mut_ptr(), p, e, a), EPT_NOT_REGISTERED);
                assert!(slots.iter().all(|p| p.is_null()));
                assert_eq!((obj, syn), ([0xcc; 20], [0xdd; 20]));
            }
            let mut slot = ptr::dangling_mut();
            assert_eq!(TowerExplode(null(), null_mut(), null_mut(), &mut slot, null_mut(), null_mut()), INVALID_ARG);
            assert!(slot.is_null());
            let ptr: *mut *mut u8 = &mut slot;
            assert_eq!(TowerExplode(TCP_TOWER.as_ptr(), null_mut(), null_mut(), ptr, ptr, null_mut()), INVALID_ARG);
            let mut tower = null_mut();
            assert_eq!(
                TowerConstruct(MAPI.as_ptr(), NDR.as_ptr(), b"ncacn_np\0".as_ptr(), null(), null(), &mut tower),
                OK
            );
            let size = tower.cast::<u32>().read_unaligned();
            for len in [0, 1, size - 1, size + 1, u32::MAX] {
                tower.cast::<u32>().write_unaligned(len);
                assert_eq!(
                    TowerExplode(tower, null_mut(), null_mut(), null_mut(), null_mut(), null_mut()),
                    EPT_NOT_REGISTERED
                );
            }
            tower.cast::<u32>().write_unaligned(size);
            for (offset, value) in [(64, 0), (66, 1), (70, 0), (72, 1)] {
                let field = tower.add(offset);
                let original = field.read_unaligned();
                field.write_unaligned(value);
                assert_eq!(
                    TowerExplode(tower, null_mut(), null_mut(), null_mut(), &mut slot, null_mut()),
                    EPT_NOT_REGISTERED
                );
                assert!(slot.is_null());
                field.write_unaligned(original);
            }
            I_RpcFree(tower.cast());
        }
    }
}
