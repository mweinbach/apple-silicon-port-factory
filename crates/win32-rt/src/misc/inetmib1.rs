// Ported from Wine 11.23 dlls/inetmib1/ (LGPL-2.1-or-later)
//! `inetmib1.dll`: Internet MIB-II SNMP Extension Agent.
//!
//! Serves real host network interface (`1.3.6.1.2.1.2.*`), MAC address
//! (`ifPhysAddress`), and IPv4 address table (`1.3.6.1.2.1.4.20.1.*`) MIB-II
//! trees via `SnmpExtensionInit`, `SnmpExtensionInitEx`, `SnmpExtensionQuery`,
//! and `SnmpExtensionTrap`, backed by POSIX `getifaddrs()`.

use crate::misc::snmpapi::{
    AsnAny, AsnObjectIdentifier, AsnOctetString, SnmpSvcGetEnterpriseOID, SnmpSvcGetUptime,
    SnmpUtilAsnAnyCpy, SnmpUtilOidCmp, SnmpUtilOidCpy, SnmpUtilOidFree, SnmpVarBindList,
    ASN_INTEGER, ASN_IPADDRESS, ASN_OBJECTIDENTIFIER, ASN_OCTETSTRING, ASN_TIMETICKS,
    SNMPAPI_NOERROR,
};
use crate::types::{BOOL, BYTE, DWORD, FALSE, HANDLE, INT, LONG, TRUE, UINT, ULONG};
use std::ffi::CStr;
use std::ptr;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// SNMP PDU types & error statuses (include/snmp.h)
// ---------------------------------------------------------------------------

const SNMP_PDU_GET: BYTE = 0xA0;
const SNMP_PDU_GETNEXT: BYTE = 0xA1;
const SNMP_PDU_SET: BYTE = 0xA3;

const SNMP_ERRORSTATUS_NOERROR: LONG = 0;
const SNMP_ERRORSTATUS_NOSUCHNAME: LONG = 2;
const SNMP_ERRORSTATUS_READONLY: LONG = 4;

static MIB2_ROOT_IDS: [UINT; 6] = [1, 3, 6, 1, 2, 1];

// ---------------------------------------------------------------------------
// Host MIB-II snapshot via POSIX getifaddrs()
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct MibInterface {
    index: u32,
    name: String,
    if_type: i32,
    mtu: i32,
    mac: Vec<u8>,
    oper_up: bool,
    ipv4: Vec<([u8; 4], [u8; 4])>,
}

fn collect_host_mib_interfaces() -> Vec<MibInterface> {
    let mut head: *mut libc::ifaddrs = ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut head) } != 0 || head.is_null() {
        return Vec::new();
    }
    let mut ifaces: Vec<MibInterface> = Vec::new();
    let mut cur = head;
    while !cur.is_null() {
        unsafe {
            let ifa = &*cur;
            if !ifa.ifa_name.is_null() {
                let name = CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned();
                let flags = ifa.ifa_flags;
                let is_loop = (flags & (libc::IFF_LOOPBACK as u32)) != 0;
                let is_up = (flags & (libc::IFF_UP as u32)) != 0;
                let pos = if let Some(p) = ifaces.iter().position(|x| x.name == name) {
                    ifaces[p].oper_up |= is_up;
                    p
                } else {
                    let idx = libc::if_nametoindex(ifa.ifa_name);
                    ifaces.push(MibInterface {
                        index: if idx == 0 { (ifaces.len() + 1) as u32 } else { idx },
                        name,
                        if_type: if is_loop { 24 } else { 6 }, // softwareLoopback or ethernetCsmacd
                        mtu: if is_loop { 16384 } else { 1500 },
                        mac: Vec::new(),
                        oper_up: is_up,
                        ipv4: Vec::new(),
                    });
                    ifaces.len() - 1
                };

                if !ifa.ifa_addr.is_null() {
                    let family = (*ifa.ifa_addr).sa_family as i32;
                    if family == libc::AF_INET {
                        let sin = ptr::read_unaligned(ifa.ifa_addr as *const libc::sockaddr_in);
                        let addr = sin.sin_addr.s_addr.to_ne_bytes();
                        let mask = if !ifa.ifa_netmask.is_null() {
                            let mlen = ((*ifa.ifa_netmask).sa_len as usize).min(8);
                            let mut mbuf = [0u8; 8];
                            ptr::copy_nonoverlapping(ifa.ifa_netmask as *const u8, mbuf.as_mut_ptr(), mlen);
                            [mbuf[4], mbuf[5], mbuf[6], mbuf[7]]
                        } else {
                            [255, 255, 255, 0]
                        };
                        if !ifaces[pos].ipv4.iter().any(|(a, _)| *a == addr) {
                            ifaces[pos].ipv4.push((addr, mask));
                        }
                    } else if family == libc::AF_LINK {
                        let sa = ifa.ifa_addr as *const u8;
                        let sa_len = (*ifa.ifa_addr).sa_len as usize;
                        if sa_len >= 8 {
                            // Darwin sockaddr_dl: sdl_len@0, sdl_family@1, sdl_index@2..4,
                            // sdl_type@4, sdl_nlen@5, sdl_alen@6, sdl_slen@7, sdl_data@8.
                            let nlen = ptr::read_unaligned(sa.add(5)) as usize;
                            let alen = ptr::read_unaligned(sa.add(6)) as usize;
                            if alen > 0 && 8 + nlen + alen <= sa_len {
                                let mut mac = vec![0u8; alen];
                                ptr::copy_nonoverlapping(sa.add(8 + nlen), mac.as_mut_ptr(), alen);
                                ifaces[pos].mac = mac;
                            }
                        }
                    }
                }
            }
            cur = ifa.ifa_next;
        }
    }
    unsafe { libc::freeifaddrs(head) };
    ifaces.sort_by_key(|x| x.index);
    ifaces
}

#[derive(Clone)]
enum MibVal {
    Int(i32),
    Ticks(u32),
    Octets(Vec<u8>),
    IpAddr([u8; 4]),
    Oid(Vec<u32>),
}

fn build_mib2_entries() -> Vec<(Vec<u32>, MibVal)> {
    let ifaces = collect_host_mib_interfaces();
    let mut entries: Vec<(Vec<u32>, MibVal)> = Vec::new();

    // system (1.3.6.1.2.1.1.*)
    entries.push((vec![1, 3, 6, 1, 2, 1, 1, 1, 0], MibVal::Octets(b"Apple Silicon Win32 Host".to_vec())));
    let ent_ids = unsafe {
        let e = ptr::read_unaligned(SnmpSvcGetEnterpriseOID());
        let mut v = Vec::with_capacity(e.idLength as usize);
        for i in 0..(e.idLength as usize) {
            v.push(ptr::read_unaligned(e.ids.add(i)));
        }
        v
    };
    entries.push((vec![1, 3, 6, 1, 2, 1, 1, 2, 0], MibVal::Oid(ent_ids)));
    entries.push((vec![1, 3, 6, 1, 2, 1, 1, 3, 0], MibVal::Ticks(unsafe { SnmpSvcGetUptime() })));
    entries.push((vec![1, 3, 6, 1, 2, 1, 1, 5, 0], MibVal::Octets(b"localhost".to_vec())));

    // ifNumber (1.3.6.1.2.1.2.1.0)
    entries.push((vec![1, 3, 6, 1, 2, 1, 2, 1, 0], MibVal::Int(ifaces.len() as i32)));

    // ifTable (1.3.6.1.2.1.2.2.1.<col>.<ifIndex>)
    for iface in &ifaces {
        let idx = iface.index;
        entries.push((vec![1, 3, 6, 1, 2, 1, 2, 2, 1, 1, idx], MibVal::Int(idx as i32)));
        entries.push((vec![1, 3, 6, 1, 2, 1, 2, 2, 1, 2, idx], MibVal::Octets(iface.name.as_bytes().to_vec())));
        entries.push((vec![1, 3, 6, 1, 2, 1, 2, 2, 1, 3, idx], MibVal::Int(iface.if_type)));
        entries.push((vec![1, 3, 6, 1, 2, 1, 2, 2, 1, 4, idx], MibVal::Int(iface.mtu)));
        entries.push((vec![1, 3, 6, 1, 2, 1, 2, 2, 1, 6, idx], MibVal::Octets(iface.mac.clone())));
        let st = if iface.oper_up { 1 } else { 2 };
        entries.push((vec![1, 3, 6, 1, 2, 1, 2, 2, 1, 7, idx], MibVal::Int(st)));
        entries.push((vec![1, 3, 6, 1, 2, 1, 2, 2, 1, 8, idx], MibVal::Int(st)));
    }

    // ipAddrTable (1.3.6.1.2.1.4.20.1.<col>.<a>.<b>.<c>.<d>)
    for iface in &ifaces {
        for &(addr, mask) in &iface.ipv4 {
            let suffix = [addr[0] as u32, addr[1] as u32, addr[2] as u32, addr[3] as u32];
            let mut k1 = vec![1, 3, 6, 1, 2, 1, 4, 20, 1, 1];
            k1.extend_from_slice(&suffix);
            entries.push((k1, MibVal::IpAddr(addr)));

            let mut k2 = vec![1, 3, 6, 1, 2, 1, 4, 20, 1, 2];
            k2.extend_from_slice(&suffix);
            entries.push((k2, MibVal::Int(iface.index as i32)));

            let mut k3 = vec![1, 3, 6, 1, 2, 1, 4, 20, 1, 3];
            k3.extend_from_slice(&suffix);
            entries.push((k3, MibVal::IpAddr(mask)));
        }
    }

    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

unsafe fn write_mib_val(dst: *mut AsnAny, val: &MibVal) {
    let mut tmp = AsnAny::zeroed();
    match val {
        MibVal::Int(n) => tmp.set_i32(ASN_INTEGER, *n),
        MibVal::Ticks(t) => tmp.set_u32(ASN_TIMETICKS, *t),
        MibVal::Octets(bytes) => {
            let mut src_any = AsnAny::zeroed();
            src_any.set_octet_string(
                ASN_OCTETSTRING,
                AsnOctetString {
                    stream: bytes.as_ptr() as *mut BYTE,
                    length: bytes.len() as UINT,
                    dynamic: FALSE,
                },
            );
            let _ = SnmpUtilAsnAnyCpy(&mut tmp, &src_any);
        }
        MibVal::IpAddr(ip) => {
            let mut src_any = AsnAny::zeroed();
            src_any.set_octet_string(
                ASN_IPADDRESS,
                AsnOctetString {
                    stream: ip.as_ptr() as *mut BYTE,
                    length: 4,
                    dynamic: FALSE,
                },
            );
            let _ = SnmpUtilAsnAnyCpy(&mut tmp, &src_any);
        }
        MibVal::Oid(ids) => {
            let mut src_any = AsnAny::zeroed();
            src_any.set_oid(AsnObjectIdentifier {
                idLength: ids.len() as UINT,
                ids: ids.as_ptr() as *mut UINT,
            });
            let _ = SnmpUtilAsnAnyCpy(&mut tmp, &src_any);
        }
    }
    let _ = ASN_OBJECTIDENTIFIER;
    ptr::write_unaligned(dst, tmp);
}

// ---------------------------------------------------------------------------
// Exported SNMP Extension Agent entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SnmpExtensionInit(
    _dw_uptime_ref: DWORD,
    ph_subagent_trap_event: *mut HANDLE,
    p_first_supported_region: *mut AsnObjectIdentifier,
) -> BOOL {
    if !ph_subagent_trap_event.is_null() {
        ptr::write_unaligned(ph_subagent_trap_event, ptr::null_mut());
    }
    if !p_first_supported_region.is_null() {
        let root = AsnObjectIdentifier {
            idLength: MIB2_ROOT_IDS.len() as UINT,
            ids: MIB2_ROOT_IDS.as_ptr() as *mut UINT,
        };
        if SnmpUtilOidCpy(p_first_supported_region, &root) != SNMPAPI_NOERROR {
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn SnmpExtensionInitEx(
    _p_next_supported_region: *mut AsnObjectIdentifier,
) -> BOOL {
    FALSE // No additional supported OID subtrees beyond MIB-2
}

pub unsafe extern "win64" fn SnmpExtensionQuery(
    b_pdu_type: BYTE,
    p_var_bind_list: *mut SnmpVarBindList,
    p_error_status: *mut LONG,
    p_error_index: *mut LONG,
) -> BOOL {
    if p_var_bind_list.is_null() || p_error_status.is_null() || p_error_index.is_null() {
        return FALSE;
    }
    let vbl = ptr::read_unaligned(p_var_bind_list);
    let mib = build_mib2_entries();
    let mut error_status: LONG = SNMP_ERRORSTATUS_NOERROR;
    let mut error_index: LONG = 0;

    for i in 0..(vbl.len as usize) {
        if error_status != SNMP_ERRORSTATUS_NOERROR {
            break;
        }
        let vb_ptr = vbl.list.add(i);
        let mut vb = ptr::read_unaligned(vb_ptr);
        let mut req_ids = Vec::with_capacity(vb.name.idLength as usize);
        if vb.name.idLength > 0 && !vb.name.ids.is_null() {
            for j in 0..(vb.name.idLength as usize) {
                req_ids.push(ptr::read_unaligned(vb.name.ids.add(j)));
            }
        }
        if !req_ids.starts_with(&MIB2_ROOT_IDS) && b_pdu_type != SNMP_PDU_GETNEXT {
            continue;
        }
        match b_pdu_type {
            SNMP_PDU_GET => {
                if let Some((_, val)) = mib.iter().find(|(k, _)| *k == req_ids) {
                    write_mib_val(&mut vb.value, val);
                    ptr::write_unaligned(vb_ptr, vb);
                } else {
                    error_status = SNMP_ERRORSTATUS_NOSUCHNAME;
                    error_index = (i + 1) as LONG;
                }
            }
            SNMP_PDU_GETNEXT => {
                if let Some((next_oid, val)) = mib.iter().find(|(k, _)| k.as_slice() > req_ids.as_slice()) {
                    SnmpUtilOidFree(&mut vb.name);
                    let src_oid = AsnObjectIdentifier {
                        idLength: next_oid.len() as UINT,
                        ids: next_oid.as_ptr() as *mut UINT,
                    };
                    let _ = SnmpUtilOidCpy(&mut vb.name, &src_oid);
                    write_mib_val(&mut vb.value, val);
                    ptr::write_unaligned(vb_ptr, vb);
                } else {
                    error_status = SNMP_ERRORSTATUS_NOSUCHNAME;
                    error_index = (i + 1) as LONG;
                }
            }
            SNMP_PDU_SET => {
                error_status = SNMP_ERRORSTATUS_READONLY;
                error_index = (i + 1) as LONG;
            }
            _ => {
                error_status = SNMP_ERRORSTATUS_NOSUCHNAME;
                error_index = (i + 1) as LONG;
            }
        }
    }

    let _ = (SnmpUtilOidCmp as *const (), INT::default());
    ptr::write_unaligned(p_error_status, error_status);
    ptr::write_unaligned(p_error_index, error_index);
    TRUE
}

pub unsafe extern "win64" fn SnmpExtensionTrap(
    _p_enterprise_oid: *mut AsnObjectIdentifier,
    _p_generic_trap_id: *mut LONG,
    _p_specific_trap_id: *mut LONG,
    _p_time_stamp: *mut ULONG,
    _p_var_bind_list: *mut SnmpVarBindList,
) -> BOOL {
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::snmpapi::{SnmpUtilOidToA, SnmpUtilVarBindFree, SnmpVarBind};
    use crate::strings;

    #[test]
    fn exports_present_in_inetmib1_table() {
        for sym in [
            "SnmpExtensionInit",
            "SnmpExtensionInitEx",
            "SnmpExtensionQuery",
            "SnmpExtensionTrap",
        ] {
            assert!(
                crate::lookup("inetmib1.dll", sym).is_some(),
                "missing inetmib1.dll!{sym}"
            );
        }
    }

    #[test]
    fn init_and_mib2_get_and_getnext_query() {
        unsafe {
            let mut trap_evt: HANDLE = 1usize as HANDLE;
            let mut root = AsnObjectIdentifier { idLength: 0, ids: ptr::null_mut() };
            assert_eq!(SnmpExtensionInit(0, &mut trap_evt, &mut root), TRUE);
            assert!(trap_evt.is_null());
            assert_eq!(strings::from_ansi(SnmpUtilOidToA(&root)), "1.3.6.1.2.1");
            assert_eq!(SnmpExtensionInitEx(&mut root), FALSE);

            // GET ifNumber (1.3.6.1.2.1.2.1.0)
            let mut ifnum_ids = [1u32, 3, 6, 1, 2, 1, 2, 1, 0];
            let mut vb = SnmpVarBind {
                name: AsnObjectIdentifier { idLength: 0, ids: ptr::null_mut() },
                value: AsnAny::zeroed(),
            };
            let src_oid = AsnObjectIdentifier { idLength: 9, ids: ifnum_ids.as_mut_ptr() };
            assert_eq!(SnmpUtilOidCpy(&mut vb.name, &src_oid), SNMPAPI_NOERROR);

            let mut list = SnmpVarBindList { list: &mut vb, len: 1 };
            let (mut err_st, mut err_idx) = (-1, -1);
            assert_eq!(SnmpExtensionQuery(SNMP_PDU_GET, &mut list, &mut err_st, &mut err_idx), TRUE);
            assert_eq!(err_st, SNMP_ERRORSTATUS_NOERROR);
            assert_eq!(err_idx, 0);
            assert_eq!(vb.value.asnType, ASN_INTEGER);
            let if_count = i32::from_le_bytes(vb.value.value[0..4].try_into().unwrap());
            assert!(if_count >= 1, "expected at least loopback interface");

            // GETNEXT from 1.3.6.1.2.1.2.1.0 should advance into ifTable (1.3.6.1.2.1.2.2.1.1.*)
            assert_eq!(SnmpExtensionQuery(SNMP_PDU_GETNEXT, &mut list, &mut err_st, &mut err_idx), TRUE);
            assert_eq!(err_st, SNMP_ERRORSTATUS_NOERROR);
            let next_oid = strings::from_ansi(SnmpUtilOidToA(&vb.name));
            assert!(next_oid.starts_with("1.3.6.1.2.1.2.2.1."), "unexpected next OID {next_oid}");

            SnmpUtilVarBindFree(&mut vb);
            SnmpUtilOidFree(&mut root);
        }
    }
}
