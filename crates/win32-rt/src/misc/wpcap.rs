// Ported from Wine 11.23 dlls/wpcap/ (LGPL-2.1-or-later)
//! `wpcap.dll` — WinPcap / Npcap packet capture and classic BPF filter runtime.
//!
//! Provides POSIX `getifaddrs()` network interface enumeration (formatted as
//! Windows `\Device\NPF_{...}` / `rpcap://` adapters with WinSock `sockaddr`
//! chains), offline `.pcap` file reading/writing, `pcap_open_dead`, a complete
//! classic cBPF virtual machine (`bpf_filter`, `bpf_validate`, `bpf_image`,
//! `pcap_offline_filter`), a BPF filter compiler (bridging macOS
//! `libpcap.A.dylib` dynamically when present, with a pure-Rust fallback for
//! iOS and restricted environments), and live capture bridge on macOS.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::ptr;
#[cfg(target_os = "macos")]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::Export;

pub const PCAP_ERRBUF_SIZE: usize = 256;

pub const PCAP_ERROR: i32 = -1;
pub const PCAP_ERROR_BREAK: i32 = -2;
pub const PCAP_ERROR_NOT_ACTIVATED: i32 = -3;
pub const PCAP_ERROR_ACTIVATED: i32 = -4;
pub const PCAP_ERROR_NO_SUCH_DEVICE: i32 = -5;
pub const PCAP_ERROR_RFMON_NOTSUP: i32 = -6;
pub const PCAP_ERROR_NOT_RFMON: i32 = -7;
pub const PCAP_ERROR_PERM_DENIED: i32 = -8;
pub const PCAP_ERROR_IFACE_NOT_UP: i32 = -9;
pub const PCAP_ERROR_CANTSET_TSTAMP_TYPE: i32 = -10;
pub const PCAP_ERROR_PROMISC_PERM_DENIED: i32 = -11;
pub const PCAP_ERROR_TSTAMP_PRECISION_NOTSUP: i32 = -12;

pub const PCAP_WARNING: i32 = 1;
pub const PCAP_WARNING_PROMISC_NOTSUP: i32 = 2;
pub const PCAP_WARNING_TSTAMP_TYPE_NOTSUP: i32 = 3;

pub const PCAP_TSTAMP_PRECISION_MICRO: i32 = 0;
pub const PCAP_TSTAMP_PRECISION_NANO: i32 = 1;

pub const PCAP_TSTAMP_HOST: i32 = 0;
pub const PCAP_TSTAMP_HOST_LOWPREC: i32 = 1;
pub const PCAP_TSTAMP_HOST_HIPREC: i32 = 2;
pub const PCAP_TSTAMP_ADAPTER: i32 = 3;
pub const PCAP_TSTAMP_ADAPTER_UNSYNCED: i32 = 4;
pub const PCAP_TSTAMP_HOST_HIPREC_UNSYNCED: i32 = 5;

pub const PCAP_IF_LOOPBACK: u32 = 0x0000_0001;
pub const PCAP_IF_UP: u32 = 0x0000_0002;
pub const PCAP_IF_RUNNING: u32 = 0x0000_0004;
pub const PCAP_IF_CONNECTION_STATUS_CONNECTED: u32 = 0x0000_0010;

pub const PCAP_SRC_FILE: i32 = 2;
pub const PCAP_SRC_IFLOCAL: i32 = 3;
pub const PCAP_SRC_IFREMOTE: i32 = 4;

pub const PCAP_OPENFLAG_PROMISCUOUS: i32 = 1;
pub const PCAP_NETMASK_UNKNOWN: u32 = 0xFFFF_FFFF;

pub const DLT_NULL: i32 = 0;
pub const DLT_EN10MB: i32 = 1;
pub const DLT_EN3MB: i32 = 2;
pub const DLT_AX25: i32 = 3;
pub const DLT_IEEE802: i32 = 6;
pub const DLT_ARCNET: i32 = 7;
pub const DLT_SLIP: i32 = 8;
pub const DLT_PPP: i32 = 9;
pub const DLT_FDDI: i32 = 10;
pub const DLT_RAW: i32 = 12;
pub const DLT_LINKTYPE_RAW: i32 = 101;
pub const DLT_IEEE802_11: i32 = 105;
pub const DLT_LOOP: i32 = 108;
pub const DLT_LINUX_SLL: i32 = 113;
pub const DLT_IEEE802_11_RADIO: i32 = 127;
pub const DLT_IPV4: i32 = 228;
pub const DLT_IPV6: i32 = 229;
pub const DLT_LINUX_SLL2: i32 = 276;

const WIN_AF_INET: u16 = 2;
const WIN_AF_INET6: u16 = 23;

const PCAP_MAGIC_MICRO: u32 = 0xA1B2_C3D4;
const PCAP_MAGIC_MICRO_SWAPPED: u32 = 0xD4C3_B2A1;
const PCAP_MAGIC_NANO: u32 = 0xA1B2_3C4D;
const PCAP_MAGIC_NANO_SWAPPED: u32 = 0x4D3C_B2A1;

// Classic cBPF instruction encoding constants (BSD / WinPcap pcap-bpf.h)
const BPF_CLASS_MASK: u16 = 0x07;
const BPF_LD: u16 = 0x00;
const BPF_LDX: u16 = 0x01;
const BPF_ST: u16 = 0x02;
const BPF_STX: u16 = 0x03;
const BPF_ALU: u16 = 0x04;
const BPF_JMP: u16 = 0x05;
const BPF_RET: u16 = 0x06;
const BPF_MISC: u16 = 0x07;

const BPF_SIZE_MASK: u16 = 0x18;
const BPF_W: u16 = 0x00;
const BPF_H: u16 = 0x08;
const BPF_B: u16 = 0x10;

const BPF_MODE_MASK: u16 = 0xe0;
const BPF_IMM: u16 = 0x00;
const BPF_ABS: u16 = 0x20;
const BPF_IND: u16 = 0x40;
const BPF_MEM: u16 = 0x60;
const BPF_LEN: u16 = 0x80;
const BPF_MSH: u16 = 0xa0;

const BPF_OP_MASK: u16 = 0xf0;
const BPF_ADD: u16 = 0x00;
const BPF_SUB: u16 = 0x10;
const BPF_MUL: u16 = 0x20;
const BPF_DIV: u16 = 0x30;
const BPF_OR: u16 = 0x40;
const BPF_AND: u16 = 0x50;
const BPF_LSH: u16 = 0x60;
const BPF_RSH: u16 = 0x70;
const BPF_NEG: u16 = 0x80;
const BPF_MOD: u16 = 0x90;
const BPF_XOR: u16 = 0xa0;

const BPF_JA: u16 = 0x00;
const BPF_JEQ: u16 = 0x10;
const BPF_JGT: u16 = 0x20;
const BPF_JGE: u16 = 0x30;
const BPF_JSET: u16 = 0x40;

const BPF_SRC_MASK: u16 = 0x08;
const BPF_K: u16 = 0x00;
const BPF_X: u16 = 0x08;

const BPF_RVAL_MASK: u16 = 0x18;
const BPF_A: u16 = 0x10;

const BPF_MISCOP_MASK: u16 = 0xf8;
const BPF_TAX: u16 = 0x00;
const BPF_TXA: u16 = 0x80;

const BPF_MEMWORDS: usize = 16;

// ============================================================================
// WinPcap / Npcap ABI structures
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BpfInsn {
    pub code: u16,
    pub jt: u8,
    pub jf: u8,
    pub k: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BpfProgram {
    pub bf_len: u32,
    pub _pad: u32,
    pub bf_insns: *mut BpfInsn,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PcapTimevalWin32 {
    pub tv_sec: i32,
    pub tv_usec: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PcapPkthdrWin32 {
    pub ts: PcapTimevalWin32,
    pub caplen: u32,
    pub len: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PcapStatWin32 {
    pub ps_recv: u32,
    pub ps_drop: u32,
    pub ps_ifdrop: u32,
    pub ps_capt: u32,
    pub ps_sent: u32,
    pub ps_netdrop: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PcapAddr {
    pub next: *mut PcapAddr,
    pub addr: *mut u8,
    pub netmask: *mut u8,
    pub broadaddr: *mut u8,
    pub dstaddr: *mut u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PcapIf {
    pub next: *mut PcapIf,
    pub name: *mut u8,
    pub description: *mut u8,
    pub addresses: *mut PcapAddr,
    pub flags: u32,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WinSockAddrIn {
    sin_family: u16,
    sin_port: u16,
    sin_addr: [u8; 4],
    sin_zero: [u8; 8],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WinSockAddrIn6 {
    sin6_family: u16,
    sin6_port: u16,
    sin6_flowinfo: u32,
    sin6_addr: [u8; 16],
    sin6_scope_id: u32,
}

#[repr(C)]
pub struct PcapSendQueue {
    pub maxlen: u32,
    pub len: u32,
    pub buffer: *mut u8,
}

#[repr(C)]
pub struct EprotoEntry {
    pub s: *const u8,
    pub p: u16,
}

unsafe impl Sync for EprotoEntry {}

// Give pcap_version one address across codegen units. Anonymous byte strings
// can be emitted separately for the PE export and pcap_lib_version().
static PCAP_VERSION_DATA: [u8; 28] = *b"1.10.4 (port-factory wpcap)\0";
pub static PCAP_VERSION_STR: &[u8] = &PCAP_VERSION_DATA;
static EPROTO_IP: &[u8] = b"ip\0";
static EPROTO_ARP: &[u8] = b"arp\0";
static EPROTO_RARP: &[u8] = b"rarp\0";
static EPROTO_IPV6: &[u8] = b"ip6\0";
static EPROTO_VLAN: &[u8] = b"vlan\0";
static EPROTO_MPLS: &[u8] = b"mpls\0";

pub static EPROTO_DB: [EprotoEntry; 7] = [
    EprotoEntry { s: EPROTO_IP.as_ptr(), p: 0x0800 },
    EprotoEntry { s: EPROTO_ARP.as_ptr(), p: 0x0806 },
    EprotoEntry { s: EPROTO_RARP.as_ptr(), p: 0x8035 },
    EprotoEntry { s: EPROTO_IPV6.as_ptr(), p: 0x86DD },
    EprotoEntry { s: EPROTO_VLAN.as_ptr(), p: 0x8100 },
    EprotoEntry { s: EPROTO_MPLS.as_ptr(), p: 0x8847 },
    EprotoEntry { s: ptr::null(), p: 0 },
];

// ============================================================================
// Static tables (DLT + timestamp types + status strings)
// ============================================================================

struct DltEntry {
    val: i32,
    name: &'static [u8],
    desc: &'static [u8],
}

static DLT_TABLE: &[DltEntry] = &[
    DltEntry { val: DLT_NULL, name: b"NULL\0", desc: b"BSD loopback\0" },
    DltEntry { val: DLT_EN10MB, name: b"EN10MB\0", desc: b"Ethernet\0" },
    DltEntry { val: DLT_EN3MB, name: b"EN3MB\0", desc: b"3Mb Ethernet\0" },
    DltEntry { val: DLT_AX25, name: b"AX25\0", desc: b"AX.25\0" },
    DltEntry { val: DLT_IEEE802, name: b"IEEE802\0", desc: b"Token Ring\0" },
    DltEntry { val: DLT_ARCNET, name: b"ARCNET\0", desc: b"BSD ARCNET\0" },
    DltEntry { val: DLT_SLIP, name: b"SLIP\0", desc: b"SLIP\0" },
    DltEntry { val: DLT_PPP, name: b"PPP\0", desc: b"PPP\0" },
    DltEntry { val: DLT_FDDI, name: b"FDDI\0", desc: b"FDDI\0" },
    DltEntry { val: DLT_RAW, name: b"RAW\0", desc: b"Raw IP\0" },
    DltEntry { val: DLT_LINKTYPE_RAW, name: b"RAW\0", desc: b"Raw IP\0" },
    DltEntry { val: DLT_IEEE802_11, name: b"IEEE802_11\0", desc: b"802.11\0" },
    DltEntry { val: DLT_LOOP, name: b"LOOP\0", desc: b"OpenBSD loopback\0" },
    DltEntry { val: DLT_LINUX_SLL, name: b"LINUX_SLL\0", desc: b"Linux cooked v1\0" },
    DltEntry { val: DLT_IEEE802_11_RADIO, name: b"IEEE802_11_RADIO\0", desc: b"802.11 plus radiotap header\0" },
    DltEntry { val: DLT_IPV4, name: b"IPV4\0", desc: b"Raw IPv4\0" },
    DltEntry { val: DLT_IPV6, name: b"IPV6\0", desc: b"Raw IPv6\0" },
    DltEntry { val: DLT_LINUX_SLL2, name: b"LINUX_SLL2\0", desc: b"Linux cooked v2\0" },
];

struct TstampEntry {
    val: i32,
    name: &'static [u8],
    desc: &'static [u8],
}

static TSTAMP_TABLE: &[TstampEntry] = &[
    TstampEntry { val: PCAP_TSTAMP_HOST, name: b"host\0", desc: b"Host\0" },
    TstampEntry { val: PCAP_TSTAMP_HOST_LOWPREC, name: b"host_lowprec\0", desc: b"Host, low precision\0" },
    TstampEntry { val: PCAP_TSTAMP_HOST_HIPREC, name: b"host_hiprec\0", desc: b"Host, high precision\0" },
    TstampEntry { val: PCAP_TSTAMP_ADAPTER, name: b"adapter\0", desc: b"Adapter\0" },
    TstampEntry { val: PCAP_TSTAMP_ADAPTER_UNSYNCED, name: b"adapter_unsynced\0", desc: b"Adapter, not synced with system time\0" },
    TstampEntry { val: PCAP_TSTAMP_HOST_HIPREC_UNSYNCED, name: b"host_hiprec_unsynced\0", desc: b"Host, high precision, not synced with system time\0" },
];

// ============================================================================
// Optional macOS dynamic libpcap.A.dylib bridge (pure-Rust fallback on iOS)
// ============================================================================

#[cfg(target_os = "macos")]
mod macos_libpcap {
    use super::{BpfInsn, BpfProgram};
    use std::ffi::c_void;
    use std::sync::OnceLock;

    #[repr(C)]
    pub struct DarwinTimeval {
        pub tv_sec: isize,
        pub tv_usec: i32,
        pub _pad: i32,
    }

    #[repr(C)]
    pub struct DarwinPcapPkthdr {
        pub ts: DarwinTimeval,
        pub caplen: u32,
        pub len: u32,
    }

    pub struct LibPcap {
        pub open_dead: unsafe extern "C" fn(i32, i32) -> *mut c_void,
        pub open_live: unsafe extern "C" fn(*const u8, i32, i32, i32, *mut u8) -> *mut c_void,
        pub close: unsafe extern "C" fn(*mut c_void),
        pub compile: unsafe extern "C" fn(*mut c_void, *mut BpfProgram, *const u8, i32, u32) -> i32,
        pub freecode: unsafe extern "C" fn(*mut BpfProgram),
        pub setfilter: unsafe extern "C" fn(*mut c_void, *mut BpfProgram) -> i32,
        pub next_ex: unsafe extern "C" fn(*mut c_void, *mut *mut DarwinPcapPkthdr, *mut *const u8) -> i32,
        pub sendpacket: unsafe extern "C" fn(*mut c_void, *const u8, i32) -> i32,
        pub setnonblock: unsafe extern "C" fn(*mut c_void, i32, *mut u8) -> i32,
        pub getnonblock: unsafe extern "C" fn(*mut c_void, *mut u8) -> i32,
        pub datalink: unsafe extern "C" fn(*mut c_void) -> i32,
        pub snapshot: unsafe extern "C" fn(*mut c_void) -> i32,
        pub geterr: unsafe extern "C" fn(*mut c_void) -> *const u8,
        pub breakloop: unsafe extern "C" fn(*mut c_void),
    }

    unsafe impl Send for LibPcap {}
    unsafe impl Sync for LibPcap {}

    static LIBPCAP: OnceLock<Option<LibPcap>> = OnceLock::new();

    pub fn get() -> Option<&'static LibPcap> {
        LIBPCAP
            .get_or_init(|| unsafe {
                let h = libc::dlopen(
                    b"/usr/lib/libpcap.A.dylib\0".as_ptr() as *const libc::c_char,
                    libc::RTLD_LAZY | libc::RTLD_LOCAL,
                );
                if h.is_null() {
                    return None;
                }
                macro_rules! sym {
                    ($name:literal) => {{
                        let p = libc::dlsym(h, concat!($name, "\0").as_ptr() as *const libc::c_char);
                        if p.is_null() {
                            return None;
                        }
                        std::mem::transmute(p)
                    }};
                }
                Some(LibPcap {
                    open_dead: sym!("pcap_open_dead"),
                    open_live: sym!("pcap_open_live"),
                    close: sym!("pcap_close"),
                    compile: sym!("pcap_compile"),
                    freecode: sym!("pcap_freecode"),
                    setfilter: sym!("pcap_setfilter"),
                    next_ex: sym!("pcap_next_ex"),
                    sendpacket: sym!("pcap_sendpacket"),
                    setnonblock: sym!("pcap_setnonblock"),
                    getnonblock: sym!("pcap_getnonblock"),
                    datalink: sym!("pcap_datalink"),
                    snapshot: sym!("pcap_snapshot"),
                    geterr: sym!("pcap_geterr"),
                    breakloop: sym!("pcap_breakloop"),
                })
            })
            .as_ref()
    }

    pub fn compile_via_libpcap(
        linktype: i32,
        snaplen: i32,
        expr: &str,
        optimize: i32,
        netmask: u32,
    ) -> Result<Vec<BpfInsn>, String> {
        let lp = get().ok_or_else(|| "libpcap unavailable".to_string())?;
        let c_expr = std::ffi::CString::new(expr).map_err(|_| "invalid filter string".to_string())?;
        unsafe {
            let dead = (lp.open_dead)(linktype, snaplen.max(64));
            if dead.is_null() {
                return Err("pcap_open_dead failed".to_string());
            }
            let mut prog = BpfProgram {
                bf_len: 0,
                _pad: 0,
                bf_insns: std::ptr::null_mut(),
            };
            let rc = (lp.compile)(dead, &mut prog, c_expr.as_ptr() as *const u8, optimize, netmask);
            if rc != 0 {
                let err_p = (lp.geterr)(dead);
                let msg = if !err_p.is_null() {
                    std::ffi::CStr::from_ptr(err_p as *const libc::c_char)
                        .to_string_lossy()
                        .into_owned()
                } else {
                    "syntax error in filter expression".to_string()
                };
                (lp.close)(dead);
                return Err(msg);
            }
            let mut out = Vec::with_capacity(prog.bf_len as usize);
            if !prog.bf_insns.is_null() && prog.bf_len > 0 {
                for i in 0..prog.bf_len as usize {
                    out.push(std::ptr::read_unaligned(prog.bf_insns.add(i)));
                }
            }
            (lp.freecode)(&mut prog);
            (lp.close)(dead);
            Ok(out)
        }
    }
}

// ============================================================================
// Pure-Rust classic cBPF VM + validator + fallback compiler
// ============================================================================

/// Validate a classic cBPF program for out-of-bounds jumps, invalid opcodes,
/// invalid scratch slots, and constant division by zero.
pub fn validate_bpf_program(insns: &[BpfInsn]) -> bool {
    let len = insns.len();
    if len == 0 || len > 4096 {
        return false;
    }
    for (i, insn) in insns.iter().enumerate() {
        let code = insn.code;
        let class = code & BPF_CLASS_MASK;
        match class {
            BPF_LD => {
                let mode = code & BPF_MODE_MASK;
                let size = code & BPF_SIZE_MASK;
                match mode {
                    BPF_IMM | BPF_LEN => {
                        if size != BPF_W {
                            return false;
                        }
                    }
                    BPF_MEM => {
                        if size != BPF_W || (insn.k as usize) >= BPF_MEMWORDS {
                            return false;
                        }
                    }
                    BPF_ABS | BPF_IND => {
                        if size != BPF_W && size != BPF_H && size != BPF_B {
                            return false;
                        }
                    }
                    _ => return false,
                }
            }
            BPF_LDX => {
                let mode = code & BPF_MODE_MASK;
                let size = code & BPF_SIZE_MASK;
                match mode {
                    BPF_IMM | BPF_LEN => {
                        if size != BPF_W {
                            return false;
                        }
                    }
                    BPF_MEM => {
                        if size != BPF_W || (insn.k as usize) >= BPF_MEMWORDS {
                            return false;
                        }
                    }
                    BPF_MSH => {
                        if size != BPF_B {
                            return false;
                        }
                    }
                    _ => return false,
                }
            }
            BPF_ST | BPF_STX => {
                if (code & !BPF_CLASS_MASK) != 0 || (insn.k as usize) >= BPF_MEMWORDS {
                    return false;
                }
            }
            BPF_ALU => {
                let op = code & BPF_OP_MASK;
                let src = code & BPF_SRC_MASK;
                match op {
                    BPF_ADD | BPF_SUB | BPF_MUL | BPF_OR | BPF_AND | BPF_LSH | BPF_RSH | BPF_XOR => {}
                    BPF_DIV | BPF_MOD => {
                        if src == BPF_K && insn.k == 0 {
                            return false;
                        }
                    }
                    BPF_NEG => {
                        if src != BPF_K {
                            return false;
                        }
                    }
                    _ => return false,
                }
            }
            BPF_JMP => {
                let op = code & BPF_OP_MASK;
                let from = i + 1;
                match op {
                    BPF_JA => {
                        let target = from.checked_add(insn.k as usize);
                        if target.is_none_or(|t| t >= len) {
                            return false;
                        }
                    }
                    BPF_JEQ | BPF_JGT | BPF_JGE | BPF_JSET => {
                        let t_target = from + insn.jt as usize;
                        let f_target = from + insn.jf as usize;
                        if t_target >= len || f_target >= len {
                            return false;
                        }
                    }
                    _ => return false,
                }
            }
            BPF_RET => {
                let rval = code & BPF_RVAL_MASK;
                if rval != BPF_K && rval != BPF_A && rval != BPF_X {
                    return false;
                }
            }
            BPF_MISC => {
                let mop = code & BPF_MISCOP_MASK;
                if mop != BPF_TAX && mop != BPF_TXA {
                    return false;
                }
            }
            _ => return false,
        }
    }
    // Last instruction must be a return.
    (insns[len - 1].code & BPF_CLASS_MASK) == BPF_RET
}

/// Execute a classic cBPF bytecode program against a packet buffer.
pub fn run_bpf_program(insns: &[BpfInsn], pkt: &[u8], wirelen: u32) -> u32 {
    if insns.is_empty() {
        return u32::MAX;
    }
    let buflen = pkt.len();
    let mut a: u32 = 0;
    let mut x: u32 = 0;
    let mut mem = [0u32; BPF_MEMWORDS];
    let mut pc: usize = 0;

    while pc < insns.len() {
        let insn = insns[pc];
        pc += 1;

        match insn.code & BPF_CLASS_MASK {
            BPF_LD => {
                let mode = insn.code & BPF_MODE_MASK;
                let size = insn.code & BPF_SIZE_MASK;
                match mode {
                    BPF_IMM => a = insn.k,
                    BPF_LEN => a = wirelen,
                    BPF_MEM => {
                        let idx = insn.k as usize;
                        if idx >= BPF_MEMWORDS {
                            return 0;
                        }
                        a = mem[idx];
                    }
                    BPF_ABS | BPF_IND => {
                        let off = if mode == BPF_ABS {
                            insn.k as usize
                        } else {
                            match (x as usize).checked_add(insn.k as usize) {
                                Some(o) => o,
                                None => return 0,
                            }
                        };
                        match size {
                            BPF_W => {
                                if off.checked_add(4).is_none_or(|e| e > buflen) {
                                    return 0;
                                }
                                a = u32::from_be_bytes([pkt[off], pkt[off + 1], pkt[off + 2], pkt[off + 3]]);
                            }
                            BPF_H => {
                                if off.checked_add(2).is_none_or(|e| e > buflen) {
                                    return 0;
                                }
                                a = u16::from_be_bytes([pkt[off], pkt[off + 1]]) as u32;
                            }
                            BPF_B => {
                                if off >= buflen {
                                    return 0;
                                }
                                a = pkt[off] as u32;
                            }
                            _ => return 0,
                        }
                    }
                    _ => return 0,
                }
            }
            BPF_LDX => {
                let mode = insn.code & BPF_MODE_MASK;
                match mode {
                    BPF_IMM => x = insn.k,
                    BPF_LEN => x = wirelen,
                    BPF_MEM => {
                        let idx = insn.k as usize;
                        if idx >= BPF_MEMWORDS {
                            return 0;
                        }
                        x = mem[idx];
                    }
                    BPF_MSH => {
                        let off = insn.k as usize;
                        if off >= buflen {
                            return 0;
                        }
                        x = ((pkt[off] & 0x0f) as u32) << 2;
                    }
                    _ => return 0,
                }
            }
            BPF_ST => {
                let idx = insn.k as usize;
                if idx >= BPF_MEMWORDS {
                    return 0;
                }
                mem[idx] = a;
            }
            BPF_STX => {
                let idx = insn.k as usize;
                if idx >= BPF_MEMWORDS {
                    return 0;
                }
                mem[idx] = x;
            }
            BPF_ALU => {
                let op = insn.code & BPF_OP_MASK;
                let rhs = if (insn.code & BPF_SRC_MASK) == BPF_X { x } else { insn.k };
                match op {
                    BPF_ADD => a = a.wrapping_add(rhs),
                    BPF_SUB => a = a.wrapping_sub(rhs),
                    BPF_MUL => a = a.wrapping_mul(rhs),
                    BPF_DIV => {
                        if rhs == 0 {
                            return 0;
                        }
                        a /= rhs;
                    }
                    BPF_MOD => {
                        if rhs == 0 {
                            return 0;
                        }
                        a %= rhs;
                    }
                    BPF_OR => a |= rhs,
                    BPF_AND => a &= rhs,
                    BPF_XOR => a ^= rhs,
                    BPF_LSH => a = if rhs >= 32 { 0 } else { a << rhs },
                    BPF_RSH => a = if rhs >= 32 { 0 } else { a >> rhs },
                    BPF_NEG => a = a.wrapping_neg(),
                    _ => return 0,
                }
            }
            BPF_JMP => {
                let op = insn.code & BPF_OP_MASK;
                if op == BPF_JA {
                    pc = match pc.checked_add(insn.k as usize) {
                        Some(next) if next < insns.len() => next,
                        _ => return 0,
                    };
                    continue;
                }
                let rhs = if (insn.code & BPF_SRC_MASK) == BPF_X { x } else { insn.k };
                let cond = match op {
                    BPF_JEQ => a == rhs,
                    BPF_JGT => a > rhs,
                    BPF_JGE => a >= rhs,
                    BPF_JSET => (a & rhs) != 0,
                    _ => return 0,
                };
                let delta = if cond { insn.jt as usize } else { insn.jf as usize };
                pc = match pc.checked_add(delta) {
                    Some(next) if next < insns.len() => next,
                    _ => return 0,
                };
            }
            BPF_RET => {
                return match insn.code & BPF_RVAL_MASK {
                    BPF_K => insn.k,
                    BPF_A => a,
                    BPF_X => x,
                    _ => 0,
                };
            }
            BPF_MISC => match insn.code & BPF_MISCOP_MASK {
                BPF_TAX => x = a,
                BPF_TXA => a = x,
                _ => return 0,
            },
            _ => return 0,
        }
    }
    0
}

fn insn(code: u16, jt: u8, jf: u8, k: u32) -> BpfInsn {
    BpfInsn { code, jt, jf, k }
}

fn parse_ipv4(s: &str) -> Option<u32> {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let a: u8 = parts[0].parse().ok()?;
    let b: u8 = parts[1].parse().ok()?;
    let c: u8 = parts[2].parse().ok()?;
    let d: u8 = parts[3].parse().ok()?;
    Some(u32::from_be_bytes([a, b, c, d]))
}

/// Pure-Rust fallback BPF compiler for common filter expressions on Ethernet
/// (`DLT_EN10MB`) and raw IP (`DLT_RAW`).
fn compile_bpf_fallback(linktype: i32, snaplen: u32, expr: &str) -> Result<Vec<BpfInsn>, String> {
    let trimmed = expr.trim();
    let cap = if snaplen == 0 { 0x0004_0000 } else { snaplen };
    if trimmed.is_empty() {
        return Ok(vec![insn(BPF_RET | BPF_K, 0, 0, cap)]);
    }

    let (negate, body) = if let Some(rest) = trimmed.strip_prefix("not ") {
        (true, rest.trim())
    } else if let Some(rest) = trimmed.strip_prefix('!') {
        (true, rest.trim())
    } else {
        (false, trimmed)
    };

    let ret_true = if negate { 0 } else { cap };
    let ret_false = if negate { cap } else { 0 };
    let is_eth = linktype == DLT_EN10MB;
    let tokens: Vec<String> = body.split_whitespace().map(|t| t.to_ascii_lowercase()).collect();

    let prog = match tokens.as_slice() {
        [t] if t == "ip" => {
            if is_eth {
                vec![
                    insn(BPF_LD | BPF_H | BPF_ABS, 0, 0, 12),
                    insn(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, 0x0800),
                    insn(BPF_RET | BPF_K, 0, 0, ret_true),
                    insn(BPF_RET | BPF_K, 0, 0, ret_false),
                ]
            } else {
                vec![
                    insn(BPF_LD | BPF_B | BPF_ABS, 0, 0, 0),
                    insn(BPF_ALU | BPF_RSH | BPF_K, 0, 0, 4),
                    insn(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, 4),
                    insn(BPF_RET | BPF_K, 0, 0, ret_true),
                    insn(BPF_RET | BPF_K, 0, 0, ret_false),
                ]
            }
        }
        [t] if t == "ip6" => {
            if is_eth {
                vec![
                    insn(BPF_LD | BPF_H | BPF_ABS, 0, 0, 12),
                    insn(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, 0x86DD),
                    insn(BPF_RET | BPF_K, 0, 0, ret_true),
                    insn(BPF_RET | BPF_K, 0, 0, ret_false),
                ]
            } else {
                vec![
                    insn(BPF_LD | BPF_B | BPF_ABS, 0, 0, 0),
                    insn(BPF_ALU | BPF_RSH | BPF_K, 0, 0, 4),
                    insn(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, 6),
                    insn(BPF_RET | BPF_K, 0, 0, ret_true),
                    insn(BPF_RET | BPF_K, 0, 0, ret_false),
                ]
            }
        }
        [t] if t == "arp" && is_eth => vec![
            insn(BPF_LD | BPF_H | BPF_ABS, 0, 0, 12),
            insn(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, 0x0806),
            insn(BPF_RET | BPF_K, 0, 0, ret_true),
            insn(BPF_RET | BPF_K, 0, 0, ret_false),
        ],
        [t] if t == "tcp" || t == "udp" || t == "icmp" => {
            let proto: u32 = match t.as_str() {
                "tcp" => 6,
                "udp" => 17,
                _ => 1,
            };
            if is_eth {
                vec![
                    insn(BPF_LD | BPF_H | BPF_ABS, 0, 0, 12),
                    insn(BPF_JMP | BPF_JEQ | BPF_K, 0, 3, 0x0800),
                    insn(BPF_LD | BPF_B | BPF_ABS, 0, 0, 23),
                    insn(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, proto),
                    insn(BPF_RET | BPF_K, 0, 0, ret_true),
                    insn(BPF_RET | BPF_K, 0, 0, ret_false),
                ]
            } else {
                vec![
                    insn(BPF_LD | BPF_B | BPF_ABS, 0, 0, 9),
                    insn(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, proto),
                    insn(BPF_RET | BPF_K, 0, 0, ret_true),
                    insn(BPF_RET | BPF_K, 0, 0, ret_false),
                ]
            }
        }
        [a, b] if a == "port" => {
            let port: u16 = b.parse().map_err(|_| format!("invalid port '{b}'"))?;
            build_port_filter(is_eth, None, None, port, ret_true, ret_false)
        }
        [a, b, c] if (a == "tcp" || a == "udp") && b == "port" => {
            let proto = if a == "tcp" { 6 } else { 17 };
            let port: u16 = c.parse().map_err(|_| format!("invalid port '{c}'"))?;
            build_port_filter(is_eth, Some(proto), None, port, ret_true, ret_false)
        }
        [a, b, c] if (a == "src" || a == "dst") && b == "port" => {
            let port: u16 = c.parse().map_err(|_| format!("invalid port '{c}'"))?;
            build_port_filter(is_eth, None, Some(a == "src"), port, ret_true, ret_false)
        }
        [a, b, c, d] if (a == "tcp" || a == "udp") && (b == "src" || b == "dst") && c == "port" => {
            let proto = if a == "tcp" { 6 } else { 17 };
            let port: u16 = d.parse().map_err(|_| format!("invalid port '{d}'"))?;
            build_port_filter(is_eth, Some(proto), Some(b == "src"), port, ret_true, ret_false)
        }
        [a, b] if a == "host" => {
            let ip = parse_ipv4(b).ok_or_else(|| format!("invalid IPv4 address '{b}'"))?;
            let ip_off = if is_eth { 14 } else { 0 };
            let mut v = Vec::new();
            if is_eth {
                v.push(insn(BPF_LD | BPF_H | BPF_ABS, 0, 0, 12));
                v.push(insn(BPF_JMP | BPF_JEQ | BPF_K, 0, 5, 0x0800));
            }
            v.push(insn(BPF_LD | BPF_W | BPF_ABS, 0, 0, ip_off + 12));
            v.push(insn(BPF_JMP | BPF_JEQ | BPF_K, 2, 0, ip));
            v.push(insn(BPF_LD | BPF_W | BPF_ABS, 0, 0, ip_off + 16));
            v.push(insn(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, ip));
            v.push(insn(BPF_RET | BPF_K, 0, 0, ret_true));
            v.push(insn(BPF_RET | BPF_K, 0, 0, ret_false));
            v
        }
        _ => return Err(format!("syntax error in filter expression: {expr}")),
    };
    Ok(prog)
}

fn build_port_filter(
    is_eth: bool,
    proto: Option<u32>,
    src_only: Option<bool>,
    port: u16,
    ret_true: u32,
    ret_false: u32,
) -> Vec<BpfInsn> {
    let ip_off: u32 = if is_eth { 14 } else { 0 };
    // Build body after verifying IPv4 + protocol + non-fragmented IPv4 packet.
    let mut body = Vec::new();
    // X = IP header length
    body.push(insn(BPF_LDX | BPF_B | BPF_MSH, 0, 0, ip_off));
    match src_only {
        Some(true) => {
            body.push(insn(BPF_LD | BPF_H | BPF_IND, 0, 0, ip_off));
            body.push(insn(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, port as u32));
        }
        Some(false) => {
            body.push(insn(BPF_LD | BPF_H | BPF_IND, 0, 0, ip_off + 2));
            body.push(insn(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, port as u32));
        }
        None => {
            body.push(insn(BPF_LD | BPF_H | BPF_IND, 0, 0, ip_off));
            body.push(insn(BPF_JMP | BPF_JEQ | BPF_K, 2, 0, port as u32));
            body.push(insn(BPF_LD | BPF_H | BPF_IND, 0, 0, ip_off + 2));
            body.push(insn(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, port as u32));
        }
    }
    body.push(insn(BPF_RET | BPF_K, 0, 0, ret_true));
    body.push(insn(BPF_RET | BPF_K, 0, 0, ret_false));

    let false_idx_from_body_start = body.len() - 1;
    let mut out = Vec::new();
    // Prefix checks jump to the final `ret_false` instruction.
    let mut prefix = Vec::new();
    if is_eth {
        prefix.push((BPF_LD | BPF_H | BPF_ABS, 0x0800u32, 12u32, true));
    }
    let proto_checks: &[u32] = match proto {
        Some(p) => &[p],
        None => &[6, 17],
    };
    let check_frag_len = 2usize;
    let proto_block_len = 1 + proto_checks.len();
    let total_prefix = (if is_eth { 2 } else { 0 }) + proto_block_len + check_frag_len;
    let total_len = total_prefix + body.len();
    let fail_pc = total_len - 1;

    if is_eth {
        out.push(insn(BPF_LD | BPF_H | BPF_ABS, 0, 0, 12));
        let jf = (fail_pc - (out.len() + 1)) as u8;
        out.push(insn(BPF_JMP | BPF_JEQ | BPF_K, 0, jf, 0x0800));
    }
    let _ = (prefix, false_idx_from_body_start);

    // Check IP protocol byte
    out.push(insn(BPF_LD | BPF_B | BPF_ABS, 0, 0, ip_off + 9));
    let frag_pc = out.len() + proto_checks.len();
    for (idx, &p) in proto_checks.iter().enumerate() {
        let cur_next = out.len() + 1;
        let jt = (frag_pc - cur_next) as u8;
        let jf = if idx + 1 == proto_checks.len() {
            (fail_pc - cur_next) as u8
        } else {
            0
        };
        out.push(insn(BPF_JMP | BPF_JEQ | BPF_K, jt, jf, p));
    }

    // Check IPv4 fragment offset == 0
    out.push(insn(BPF_LD | BPF_H | BPF_ABS, 0, 0, ip_off + 6));
    let jf = (fail_pc - (out.len() + 1)) as u8;
    out.push(insn(BPF_JMP | BPF_JSET | BPF_K, jf, 0, 0x1FFF));

    out.extend(body);
    out
}

fn compile_filter_expr(
    linktype: i32,
    snaplen: i32,
    expr: &str,
    optimize: i32,
    netmask: u32,
) -> Result<Vec<BpfInsn>, String> {
    #[cfg(target_os = "macos")]
    {
        if let Ok(insns) = macos_libpcap::compile_via_libpcap(linktype, snaplen, expr, optimize, netmask) {
            return Ok(insns);
        }
    }
    let _ = (optimize, netmask);
    compile_bpf_fallback(linktype, snaplen.max(0) as u32, expr)
}

// ============================================================================
// Pcap handle & dumper state
// ============================================================================

enum PcapKind {
    Dead,
    Unactivated {
        source: String,
    },
    Offline {
        file: File,
        swapped: bool,
        nano: bool,
        version_major: u16,
        version_minor: u16,
    },
    #[cfg(target_os = "macos")]
    LiveMacos {
        raw: usize, // *mut c_void from libpcap.A.dylib
    },
}

struct PcapHandle {
    kind: PcapKind,
    linktype: i32,
    snaplen: i32,
    promisc: i32,
    timeout_ms: i32,
    bufsize: i32,
    rfmon: i32,
    immediate: i32,
    nonblock: i32,
    tstamp_type: i32,
    tstamp_precision: i32,
    filter: Option<Vec<BpfInsn>>,
    stats: PcapStatWin32,
    last_hdr: Box<PcapPkthdrWin32>,
    last_pkt: Vec<u8>,
    errbuf: Box<[u8; PCAP_ERRBUF_SIZE]>,
}

impl PcapHandle {
    fn new(kind: PcapKind, linktype: i32, snaplen: i32, precision: i32) -> Self {
        Self {
            kind,
            linktype,
            snaplen: if snaplen <= 0 { 65535 } else { snaplen },
            promisc: 0,
            timeout_ms: 0,
            bufsize: 2 * 1024 * 1024,
            rfmon: 0,
            immediate: 0,
            nonblock: 0,
            tstamp_type: PCAP_TSTAMP_HOST,
            tstamp_precision: precision,
            filter: None,
            stats: PcapStatWin32::default(),
            last_hdr: Box::new(PcapPkthdrWin32::default()),
            last_pkt: Vec::new(),
            errbuf: Box::new([0u8; PCAP_ERRBUF_SIZE]),
        }
    }

    fn set_err(&mut self, msg: &str) {
        let bytes = msg.as_bytes();
        let n = bytes.len().min(PCAP_ERRBUF_SIZE - 1);
        self.errbuf[..n].copy_from_slice(&bytes[..n]);
        self.errbuf[n] = 0;
    }

    fn is_activated(&self) -> bool {
        !matches!(self.kind, PcapKind::Unactivated { .. })
    }
}

struct PcapHandleEntry {
    break_loop: AtomicBool,
    #[cfg(target_os = "macos")]
    live_raw: AtomicUsize,
    #[cfg(target_os = "macos")]
    live_io_lock: Mutex<()>,
    inner: Mutex<PcapHandle>,
}

#[cfg(target_os = "macos")]
impl Drop for PcapHandleEntry {
    fn drop(&mut self) {
        let raw = self.live_raw.swap(0, Ordering::AcqRel);
        if raw != 0 {
            if let Some(lp) = macos_libpcap::get() {
                unsafe { (lp.close)(raw as *mut std::ffi::c_void) };
            }
        }
    }
}

struct PcapDumper {
    file: File,
}

static PCAP_HANDLES: OnceLock<Mutex<HashMap<usize, Arc<PcapHandleEntry>>>> = OnceLock::new();
static PCAP_DUMPERS: OnceLock<Mutex<HashMap<usize, Box<PcapDumper>>>> = OnceLock::new();
static NEXT_ID: OnceLock<Mutex<usize>> = OnceLock::new();
static LOOKUPDEV_NAME: OnceLock<Mutex<Option<CString>>> = OnceLock::new();

fn handles() -> &'static Mutex<HashMap<usize, Arc<PcapHandleEntry>>> {
    PCAP_HANDLES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn get_handle(pcap: usize) -> Option<Arc<PcapHandleEntry>> {
    handles().lock().unwrap().get(&pcap).cloned()
}

fn dumpers() -> &'static Mutex<HashMap<usize, Box<PcapDumper>>> {
    PCAP_DUMPERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn alloc_handle(h: PcapHandle) -> usize {
    #[cfg(target_os = "macos")]
    let initial_raw = match h.kind {
        PcapKind::LiveMacos { raw } => raw,
        _ => 0,
    };
    let entry = Arc::new(PcapHandleEntry {
        break_loop: AtomicBool::new(false),
        #[cfg(target_os = "macos")]
        live_raw: AtomicUsize::new(initial_raw),
        #[cfg(target_os = "macos")]
        live_io_lock: Mutex::new(()),
        inner: Mutex::new(h),
    });
    let id = {
        let mut g = NEXT_ID.get_or_init(|| Mutex::new(0x5043_0000)).lock().unwrap();
        *g = g.wrapping_add(0x10);
        *g
    };
    handles().lock().unwrap().insert(id, entry);
    id
}

fn alloc_dumper(d: PcapDumper) -> usize {
    let id = {
        let mut g = NEXT_ID.get_or_init(|| Mutex::new(0x5043_0000)).lock().unwrap();
        *g = g.wrapping_add(0x10);
        *g
    };
    dumpers().lock().unwrap().insert(id, Box::new(d));
    id
}

// ============================================================================
// Guest buffer / string helpers
// ============================================================================

unsafe fn write_errbuf(errbuf: *mut u8, msg: &str) {
    if errbuf.is_null() {
        return;
    }
    let bytes = msg.as_bytes();
    let n = bytes.len().min(PCAP_ERRBUF_SIZE - 1);
    ptr::copy_nonoverlapping(bytes.as_ptr(), errbuf, n);
    ptr::write_unaligned(errbuf.add(n), 0);
}

unsafe fn read_cstr(p: *const u8) -> Option<String> {
    if p.is_null() {
        return None;
    }
    Some(CStr::from_ptr(p as *const libc::c_char).to_string_lossy().into_owned())
}

unsafe fn alloc_cstr(s: &str) -> *mut u8 {
    let bytes = s.as_bytes();
    let ptr = libc::malloc(bytes.len() + 1) as *mut u8;
    if !ptr.is_null() {
        ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        ptr::write_unaligned(ptr.add(bytes.len()), 0);
    }
    ptr
}

/// Convert a Darwin `libc::sockaddr` (including truncated `ifa_netmask` buffers
/// where `sa_len` may be shorter than `sizeof(sockaddr_in[6])` and `sa_family`
/// may be 0) to a heap-allocated Windows `sockaddr`.
unsafe fn convert_darwin_sockaddr(sa: *const libc::sockaddr, fallback_family: Option<i32>) -> *mut u8 {
    if sa.is_null() {
        return ptr::null_mut();
    }
    let sa_len = (*sa).sa_len as usize;
    let raw_family = (*sa).sa_family as i32;
    let family = if raw_family == 0 {
        fallback_family.unwrap_or(0)
    } else {
        raw_family
    };
    if family == libc::AF_INET {
        let mut raw = [0u8; std::mem::size_of::<libc::sockaddr_in>()];
        let copy_len = sa_len.min(raw.len());
        ptr::copy_nonoverlapping(sa as *const u8, raw.as_mut_ptr(), copy_len);
        let sin = ptr::read_unaligned(raw.as_ptr() as *const libc::sockaddr_in);
        let win = WinSockAddrIn {
            sin_family: WIN_AF_INET,
            sin_port: sin.sin_port,
            sin_addr: sin.sin_addr.s_addr.to_ne_bytes(),
            sin_zero: [0; 8],
        };
        let p = libc::malloc(std::mem::size_of::<WinSockAddrIn>()) as *mut u8;
        if !p.is_null() {
            ptr::write_unaligned(p as *mut WinSockAddrIn, win);
        }
        p
    } else if family == libc::AF_INET6 {
        let mut raw = [0u8; std::mem::size_of::<libc::sockaddr_in6>()];
        let copy_len = sa_len.min(raw.len());
        ptr::copy_nonoverlapping(sa as *const u8, raw.as_mut_ptr(), copy_len);
        let sin6 = ptr::read_unaligned(raw.as_ptr() as *const libc::sockaddr_in6);
        let win6 = WinSockAddrIn6 {
            sin6_family: WIN_AF_INET6,
            sin6_port: sin6.sin6_port,
            sin6_flowinfo: sin6.sin6_flowinfo,
            sin6_addr: sin6.sin6_addr.s6_addr,
            sin6_scope_id: sin6.sin6_scope_id,
        };
        let p = libc::malloc(std::mem::size_of::<WinSockAddrIn6>()) as *mut u8;
        if !p.is_null() {
            ptr::write_unaligned(p as *mut WinSockAddrIn6, win6);
        }
        p
    } else {
        ptr::null_mut()
    }
}

/// Strip `\Device\NPF_{...}` / `rpcap://` wrappers to obtain the host interface name.
fn extract_host_iface(source: &str) -> String {
    let mut s = source.trim();
    if let Some(rest) = s.strip_prefix("rpcap://") {
        s = rest;
    }
    if let Some(rest) = s.strip_prefix(r"\Device\NPF_") {
        s = rest;
    }
    if s.starts_with('{') && s.ends_with('}') && s.len() >= 2 {
        s = &s[1..s.len() - 1];
    }
    s.to_string()
}

fn host_iface_exists(name: &str) -> bool {
    let mut ifap: *mut libc::ifaddrs = ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut ifap) } != 0 || ifap.is_null() {
        return false;
    }
    let mut found = false;
    let mut cur = ifap;
    while !cur.is_null() {
        unsafe {
            if !(*cur).ifa_name.is_null() {
                let n = CStr::from_ptr((*cur).ifa_name).to_string_lossy();
                if n == name {
                    found = true;
                    break;
                }
            }
            cur = (*cur).ifa_next;
        }
    }
    unsafe { libc::freeifaddrs(ifap) };
    found
}

fn find_all_devices_impl(prefix: Option<&str>, alldevsp: *mut *mut PcapIf, errbuf: *mut u8) -> i32 {
    if alldevsp.is_null() {
        unsafe { write_errbuf(errbuf, "Invalid output pointer") };
        return PCAP_ERROR;
    }
    unsafe { ptr::write_unaligned(alldevsp, ptr::null_mut()) };

    let mut ifap: *mut libc::ifaddrs = ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut ifap) } != 0 || ifap.is_null() {
        unsafe { write_errbuf(errbuf, "getifaddrs failed") };
        return PCAP_ERROR;
    }

    // Group addresses by interface name while preserving discovery order.
    struct DevAcc {
        name: String,
        flags: u32,
        addrs: Vec<(*mut u8, *mut u8, *mut u8, *mut u8)>,
    }
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, DevAcc> = HashMap::new();

    unsafe {
        let mut cur = ifap;
        while !cur.is_null() {
            let ifa = &*cur;
            if !ifa.ifa_name.is_null() {
                let name = CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned();
                let mut flags = 0u32;
                let iff = ifa.ifa_flags as i32;
                if (iff & libc::IFF_LOOPBACK) != 0 {
                    flags |= PCAP_IF_LOOPBACK;
                }
                if (iff & libc::IFF_UP) != 0 {
                    flags |= PCAP_IF_UP;
                }
                if (iff & libc::IFF_RUNNING) != 0 {
                    flags |= PCAP_IF_RUNNING | PCAP_IF_CONNECTION_STATUS_CONNECTED;
                }
                if !map.contains_key(&name) {
                    order.push(name.clone());
                    map.insert(
                        name.clone(),
                        DevAcc {
                            name: name.clone(),
                            flags,
                            addrs: Vec::new(),
                        },
                    );
                }
                if let Some(entry) = map.get_mut(&name) {
                    entry.flags |= flags;
                    let fam = if !ifa.ifa_addr.is_null() {
                        Some((*ifa.ifa_addr).sa_family as i32)
                    } else {
                        None
                    };
                    let addr = convert_darwin_sockaddr(ifa.ifa_addr, None);
                    if !addr.is_null() {
                        let mask = convert_darwin_sockaddr(ifa.ifa_netmask, fam);
                        let broad = if (iff & libc::IFF_BROADCAST) != 0 {
                            convert_darwin_sockaddr(ifa.ifa_dstaddr, fam)
                        } else {
                            ptr::null_mut()
                        };
                        let dst = if (iff & libc::IFF_POINTOPOINT) != 0 {
                            convert_darwin_sockaddr(ifa.ifa_dstaddr, fam)
                        } else {
                            ptr::null_mut()
                        };
                        entry.addrs.push((addr, mask, broad, dst));
                    }
                }
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(ifap);

        let mut head: *mut PcapIf = ptr::null_mut();
        let mut tail: *mut PcapIf = ptr::null_mut();

        for name in order {
            let Some(dev) = map.remove(&name) else {
                continue;
            };
            let node = libc::calloc(1, std::mem::size_of::<PcapIf>()) as *mut PcapIf;
            if node.is_null() {
                pcap_freealldevs(head);
                write_errbuf(errbuf, "Out of memory");
                return PCAP_ERROR;
            }
            let win_name = match prefix {
                Some(p) if !p.is_empty() => format!("{p}\\Device\\NPF_{{{}}}", dev.name),
                _ => format!("\\Device\\NPF_{{{}}}", dev.name),
            };
            let desc = if (dev.flags & PCAP_IF_LOOPBACK) != 0 {
                format!("Loopback interface ({})", dev.name)
            } else {
                format!("Network adapter ({})", dev.name)
            };

            let mut a_head: *mut PcapAddr = ptr::null_mut();
            let mut a_tail: *mut PcapAddr = ptr::null_mut();
            for (addr, mask, broad, dst) in dev.addrs {
                let anode = libc::calloc(1, std::mem::size_of::<PcapAddr>()) as *mut PcapAddr;
                if anode.is_null() {
                    libc::free(addr as *mut libc::c_void);
                    libc::free(mask as *mut libc::c_void);
                    libc::free(broad as *mut libc::c_void);
                    libc::free(dst as *mut libc::c_void);
                    continue;
                }
                ptr::write_unaligned(
                    anode,
                    PcapAddr {
                        next: ptr::null_mut(),
                        addr,
                        netmask: mask,
                        broadaddr: broad,
                        dstaddr: dst,
                    },
                );
                if a_head.is_null() {
                    a_head = anode;
                } else {
                    (*a_tail).next = anode;
                }
                a_tail = anode;
            }

            ptr::write_unaligned(
                node,
                PcapIf {
                    next: ptr::null_mut(),
                    name: alloc_cstr(&win_name),
                    description: alloc_cstr(&desc),
                    addresses: a_head,
                    flags: dev.flags,
                    _pad: 0,
                },
            );
            if head.is_null() {
                head = node;
            } else {
                (*tail).next = node;
            }
            tail = node;
        }

        ptr::write_unaligned(alldevsp, head);
    }
    0
}

fn open_live_impl(source: *const u8, snaplen: i32, promisc: i32, to_ms: i32, errbuf: *mut u8) -> usize {
    let Some(src_str) = (unsafe { read_cstr(source) }) else {
        unsafe { write_errbuf(errbuf, "No capture device specified") };
        return 0;
    };
    let iface = extract_host_iface(&src_str);
    if iface.is_empty() || !host_iface_exists(&iface) {
        unsafe { write_errbuf(errbuf, &format!("No such device: {src_str}")) };
        return 0;
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(lp) = macos_libpcap::get() {
            if let Ok(c_iface) = CString::new(iface.as_str()) {
                let mut local_err = [0u8; PCAP_ERRBUF_SIZE];
                let raw = unsafe {
                    (lp.open_live)(
                        c_iface.as_ptr() as *const u8,
                        snaplen,
                        promisc,
                        to_ms,
                        local_err.as_mut_ptr(),
                    )
                };
                if !raw.is_null() {
                    let linktype = unsafe { (lp.datalink)(raw) };
                    let snap = unsafe { (lp.snapshot)(raw) };
                    let mut h = PcapHandle::new(
                        PcapKind::LiveMacos { raw: raw as usize },
                        linktype,
                        snap,
                        PCAP_TSTAMP_PRECISION_MICRO,
                    );
                    h.promisc = promisc;
                    h.timeout_ms = to_ms;
                    return alloc_handle(h);
                }
                let msg = unsafe {
                    CStr::from_ptr(local_err.as_ptr() as *const libc::c_char)
                        .to_string_lossy()
                        .into_owned()
                };
                unsafe {
                    write_errbuf(
                        errbuf,
                        if msg.is_empty() {
                            "Permission denied opening capture device"
                        } else {
                            &msg
                        },
                    );
                }
                return 0;
            }
        }
    }

    let _ = (snaplen, promisc, to_ms);
    unsafe { write_errbuf(errbuf, "Live packet capture is not permitted on this platform") };
    0
}

fn resolve_host_path(win_path: &str) -> std::path::PathBuf {
    crate::path::to_host(win_path).unwrap_or_else(|| std::path::PathBuf::from(win_path))
}

fn open_offline_impl(fname: *const u8, precision: i32, errbuf: *mut u8) -> usize {
    let Some(win_path) = (unsafe { read_cstr(fname) }) else {
        unsafe { write_errbuf(errbuf, "Null filename") };
        return 0;
    };
    let host_path = resolve_host_path(&win_path);
    let mut file = match File::open(&host_path).or_else(|_| File::open(&win_path)) {
        Ok(f) => f,
        Err(e) => {
            unsafe { write_errbuf(errbuf, &format!("Cannot open capture file: {e}")) };
            return 0;
        }
    };
    let mut hdr = [0u8; 24];
    if file.read_exact(&mut hdr).is_err() {
        unsafe { write_errbuf(errbuf, "Truncated pcap file header") };
        return 0;
    }
    let magic = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let (swapped, nano) = match magic {
        PCAP_MAGIC_MICRO => (false, false),
        PCAP_MAGIC_MICRO_SWAPPED => (true, false),
        PCAP_MAGIC_NANO => (false, true),
        PCAP_MAGIC_NANO_SWAPPED => (true, true),
        _ => {
            unsafe { write_errbuf(errbuf, "Bad dump file format") };
            return 0;
        }
    };
    let r16 = |o: usize| {
        if swapped {
            u16::from_be_bytes([hdr[o], hdr[o + 1]])
        } else {
            u16::from_le_bytes([hdr[o], hdr[o + 1]])
        }
    };
    let r32 = |o: usize| {
        if swapped {
            u32::from_be_bytes([hdr[o], hdr[o + 1], hdr[o + 2], hdr[o + 3]])
        } else {
            u32::from_le_bytes([hdr[o], hdr[o + 1], hdr[o + 2], hdr[o + 3]])
        }
    };
    let version_major = r16(4);
    let version_minor = r16(6);
    let snaplen = r32(16) as i32;
    let linktype = r32(20) as i32;
    let prec = if precision == PCAP_TSTAMP_PRECISION_NANO {
        PCAP_TSTAMP_PRECISION_NANO
    } else {
        PCAP_TSTAMP_PRECISION_MICRO
    };
    alloc_handle(PcapHandle::new(
        PcapKind::Offline {
            file,
            swapped,
            nano,
            version_major,
            version_minor,
        },
        linktype,
        snaplen,
        prec,
    ))
}

// ============================================================================
// Exported WinPcap / Npcap APIs
// ============================================================================

pub unsafe extern "win64" fn pcap_lib_version() -> *const u8 {
    PCAP_VERSION_STR.as_ptr()
}

pub unsafe extern "win64" fn pcap_init(opt: u32, errbuf: *mut u8) -> i32 {
    // PCAP_CHAR_ENC_LOCAL (0), PCAP_CHAR_ENC_UTF_8 (1), PCAP_MMAP_32BIT (2)
    if opt > 2 {
        write_errbuf(errbuf, "Unsupported pcap_init option");
        return PCAP_ERROR;
    }
    0
}

pub unsafe extern "win64" fn pcap_wsockinit() -> i32 {
    0
}

pub unsafe extern "win64" fn pcap_findalldevs(alldevsp: *mut *mut PcapIf, errbuf: *mut u8) -> i32 {
    find_all_devices_impl(None, alldevsp, errbuf)
}

pub unsafe extern "win64" fn pcap_findalldevs_ex(
    source: *const u8,
    _auth: *mut u8,
    alldevsp: *mut *mut PcapIf,
    errbuf: *mut u8,
) -> i32 {
    let src = read_cstr(source);
    let prefix = src.as_deref().and_then(|s| {
        if s.starts_with("rpcap://") {
            Some("rpcap://")
        } else {
            None
        }
    });
    find_all_devices_impl(prefix, alldevsp, errbuf)
}

pub unsafe extern "win64" fn pcap_freealldevs(mut alldevs: *mut PcapIf) {
    while !alldevs.is_null() {
        let dev = ptr::read_unaligned(alldevs);
        if !dev.name.is_null() {
            libc::free(dev.name as *mut libc::c_void);
        }
        if !dev.description.is_null() {
            libc::free(dev.description as *mut libc::c_void);
        }
        let mut a = dev.addresses;
        while !a.is_null() {
            let addr = ptr::read_unaligned(a);
            if !addr.addr.is_null() {
                libc::free(addr.addr as *mut libc::c_void);
            }
            if !addr.netmask.is_null() {
                libc::free(addr.netmask as *mut libc::c_void);
            }
            if !addr.broadaddr.is_null() {
                libc::free(addr.broadaddr as *mut libc::c_void);
            }
            if !addr.dstaddr.is_null() {
                libc::free(addr.dstaddr as *mut libc::c_void);
            }
            libc::free(a as *mut libc::c_void);
            a = addr.next;
        }
        libc::free(alldevs as *mut libc::c_void);
        alldevs = dev.next;
    }
}

pub unsafe extern "win64" fn pcap_lookupdev(errbuf: *mut u8) -> *const u8 {
    let mut guard = LOOKUPDEV_NAME.get_or_init(|| Mutex::new(None)).lock().unwrap();
    if let Some(ref c) = *guard {
        return c.as_ptr() as *const u8;
    }
    let mut devs: *mut PcapIf = ptr::null_mut();
    if pcap_findalldevs(&mut devs, errbuf) != 0 || devs.is_null() {
        return ptr::null();
    }
    let first = ptr::read_unaligned(devs);
    let name = read_cstr(first.name).unwrap_or_default();
    pcap_freealldevs(devs);
    if let Ok(cs) = CString::new(name) {
        let ptr = cs.as_ptr() as *const u8;
        *guard = Some(cs);
        ptr
    } else {
        ptr::null()
    }
}

pub unsafe extern "win64" fn pcap_lookupnet(
    device: *const u8,
    netp: *mut u32,
    maskp: *mut u32,
    errbuf: *mut u8,
) -> i32 {
    let Some(dev_str) = read_cstr(device) else {
        write_errbuf(errbuf, "No device specified");
        return PCAP_ERROR;
    };
    let iface = extract_host_iface(&dev_str);
    let mut ifap: *mut libc::ifaddrs = ptr::null_mut();
    if libc::getifaddrs(&mut ifap) != 0 || ifap.is_null() {
        write_errbuf(errbuf, "getifaddrs failed");
        return PCAP_ERROR;
    }
    let mut found_iface = false;
    let mut found_v4 = false;
    let mut cur = ifap;
    while !cur.is_null() {
        let ifa = &*cur;
        if !ifa.ifa_name.is_null() {
            let n = CStr::from_ptr(ifa.ifa_name).to_string_lossy();
            if n == iface {
                found_iface = true;
                if !ifa.ifa_addr.is_null() && (*ifa.ifa_addr).sa_family as i32 == libc::AF_INET {
                    let sin = ptr::read_unaligned(ifa.ifa_addr as *const libc::sockaddr_in);
                    let mask = if !ifa.ifa_netmask.is_null() {
                        let mlen = ((*ifa.ifa_netmask).sa_len as usize).min(8);
                        let mut mbuf = [0u8; 8];
                        ptr::copy_nonoverlapping(ifa.ifa_netmask as *const u8, mbuf.as_mut_ptr(), mlen);
                        u32::from_ne_bytes([mbuf[4], mbuf[5], mbuf[6], mbuf[7]])
                    } else {
                        0x00FF_FFFFu32
                    };
                    let net = sin.sin_addr.s_addr & mask;
                    if !netp.is_null() {
                        ptr::write_unaligned(netp, net);
                    }
                    if !maskp.is_null() {
                        ptr::write_unaligned(maskp, mask);
                    }
                    found_v4 = true;
                    break;
                }
            }
        }
        cur = ifa.ifa_next;
    }
    libc::freeifaddrs(ifap);
    if found_v4 {
        0
    } else if found_iface {
        if !netp.is_null() {
            ptr::write_unaligned(netp, 0);
        }
        if !maskp.is_null() {
            ptr::write_unaligned(maskp, 0);
        }
        0
    } else {
        write_errbuf(errbuf, &format!("No such device: {dev_str}"));
        PCAP_ERROR
    }
}

pub unsafe extern "win64" fn pcap_parsesrcstr(
    source: *const u8,
    ret_type: *mut i32,
    host: *mut u8,
    port: *mut u8,
    name: *mut u8,
    errbuf: *mut u8,
) -> i32 {
    if !host.is_null() {
        ptr::write_unaligned(host, 0);
    }
    if !port.is_null() {
        ptr::write_unaligned(port, 0);
    }
    if !name.is_null() {
        ptr::write_unaligned(name, 0);
    }
    let Some(s) = read_cstr(source) else {
        write_errbuf(errbuf, "The source string is NULL.");
        return PCAP_ERROR;
    };

    let (kind, rest) = if let Some(r) = s.strip_prefix("rpcap://") {
        (PCAP_SRC_IFLOCAL, r)
    } else if let Some(r) = s.strip_prefix("file://") {
        (PCAP_SRC_FILE, r)
    } else {
        (PCAP_SRC_IFLOCAL, s.as_str())
    };
    if !ret_type.is_null() {
        ptr::write_unaligned(ret_type, kind);
    }
    if rest.is_empty() {
        write_errbuf(errbuf, "The name has not been specified in the source string.");
        return PCAP_ERROR;
    }
    if !name.is_null() {
        let bytes = rest.as_bytes();
        ptr::copy_nonoverlapping(bytes.as_ptr(), name, bytes.len());
        ptr::write_unaligned(name.add(bytes.len()), 0);
    }
    0
}

pub unsafe extern "win64" fn pcap_createsrcstr(
    source: *mut u8,
    src_type: i32,
    host: *const u8,
    port: *const u8,
    name: *const u8,
    errbuf: *mut u8,
) -> i32 {
    if source.is_null() {
        write_errbuf(errbuf, "Output buffer is NULL.");
        return PCAP_ERROR;
    }
    let name_s = read_cstr(name).unwrap_or_default();
    let host_s = read_cstr(host).unwrap_or_default();
    let port_s = read_cstr(port).unwrap_or_default();

    let out = match src_type {
        PCAP_SRC_FILE => format!("file://{name_s}"),
        PCAP_SRC_IFLOCAL => format!("rpcap://{name_s}"),
        PCAP_SRC_IFREMOTE => {
            if host_s.is_empty() {
                write_errbuf(errbuf, "Host must be specified for remote capture.");
                return PCAP_ERROR;
            }
            if port_s.is_empty() {
                format!("rpcap://{host_s}/{name_s}")
            } else {
                format!("rpcap://{host_s}:{port_s}/{name_s}")
            }
        }
        _ => {
            write_errbuf(errbuf, "Unknown source type.");
            return PCAP_ERROR;
        }
    };
    let bytes = out.as_bytes();
    ptr::copy_nonoverlapping(bytes.as_ptr(), source, bytes.len());
    ptr::write_unaligned(source.add(bytes.len()), 0);
    0
}

pub unsafe extern "win64" fn pcap_open_dead(linktype: i32, snaplen: i32) -> usize {
    pcap_open_dead_with_tstamp_precision(linktype, snaplen, PCAP_TSTAMP_PRECISION_MICRO)
}

pub unsafe extern "win64" fn pcap_open_dead_with_tstamp_precision(
    linktype: i32,
    snaplen: i32,
    precision: i32,
) -> usize {
    let prec = if precision == PCAP_TSTAMP_PRECISION_NANO {
        PCAP_TSTAMP_PRECISION_NANO
    } else {
        PCAP_TSTAMP_PRECISION_MICRO
    };
    alloc_handle(PcapHandle::new(PcapKind::Dead, linktype, snaplen, prec))
}

pub unsafe extern "win64" fn pcap_create(source: *const u8, errbuf: *mut u8) -> usize {
    let src = read_cstr(source).unwrap_or_else(|| "any".to_string());
    if src.is_empty() {
        write_errbuf(errbuf, "Empty source string");
        return 0;
    }
    alloc_handle(PcapHandle::new(
        PcapKind::Unactivated { source: src },
        DLT_EN10MB,
        65535,
        PCAP_TSTAMP_PRECISION_MICRO,
    ))
}

pub unsafe extern "win64" fn pcap_activate(pcap: usize) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let mut h = entry.inner.lock().unwrap();
    let source = match &h.kind {
        PcapKind::Unactivated { source } => source.clone(),
        _ => return PCAP_ERROR_ACTIVATED,
    };
    let iface = extract_host_iface(&source);
    if !host_iface_exists(&iface) {
        h.set_err(&format!("No such device: {source}"));
        return PCAP_ERROR_NO_SUCH_DEVICE;
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(lp) = macos_libpcap::get() {
            if let Ok(c_iface) = CString::new(iface.as_str()) {
                let mut local_err = [0u8; PCAP_ERRBUF_SIZE];
                let raw = (lp.open_live)(
                    c_iface.as_ptr() as *const u8,
                    h.snaplen,
                    h.promisc,
                    h.timeout_ms,
                    local_err.as_mut_ptr(),
                );
                if !raw.is_null() {
                    h.linktype = (lp.datalink)(raw);
                    h.snaplen = (lp.snapshot)(raw);
                    h.kind = PcapKind::LiveMacos { raw: raw as usize };
                    entry.live_raw.store(raw as usize, Ordering::Release);
                    return 0;
                }
                let msg = CStr::from_ptr(local_err.as_ptr() as *const libc::c_char)
                    .to_string_lossy()
                    .into_owned();
                h.set_err(&msg);
                return PCAP_ERROR_PERM_DENIED;
            }
        }
    }

    h.set_err("Permission denied activating capture handle");
    PCAP_ERROR_PERM_DENIED
}

pub unsafe extern "win64" fn pcap_open_live(
    source: *const u8,
    snaplen: i32,
    promisc: i32,
    to_ms: i32,
    errbuf: *mut u8,
) -> usize {
    open_live_impl(source, snaplen, promisc, to_ms, errbuf)
}

pub unsafe extern "win64" fn pcap_open(
    source: *const u8,
    snaplen: i32,
    flags: i32,
    read_timeout: i32,
    _auth: *mut u8,
    errbuf: *mut u8,
) -> usize {
    open_live_impl(source, snaplen, flags & PCAP_OPENFLAG_PROMISCUOUS, read_timeout, errbuf)
}

pub unsafe extern "win64" fn pcap_open_offline(fname: *const u8, errbuf: *mut u8) -> usize {
    open_offline_impl(fname, PCAP_TSTAMP_PRECISION_MICRO, errbuf)
}

pub unsafe extern "win64" fn pcap_open_offline_with_tstamp_precision(
    fname: *const u8,
    precision: i32,
    errbuf: *mut u8,
) -> usize {
    open_offline_impl(fname, precision, errbuf)
}

pub unsafe extern "win64" fn pcap_hopen_offline(_osfd: isize, errbuf: *mut u8) -> usize {
    write_errbuf(errbuf, "pcap_hopen_offline not supported");
    0
}

pub unsafe extern "win64" fn pcap_hopen_offline_with_tstamp_precision(
    _osfd: isize,
    _precision: i32,
    errbuf: *mut u8,
) -> usize {
    write_errbuf(errbuf, "pcap_hopen_offline_with_tstamp_precision not supported");
    0
}

pub unsafe extern "win64" fn pcap_close(pcap: usize) {
    let removed = handles().lock().unwrap().remove(&pcap);
    if let Some(entry) = removed {
        entry.break_loop.store(true, Ordering::SeqCst);
        #[cfg(target_os = "macos")]
        {
            let raw = entry.live_raw.load(Ordering::Acquire);
            if raw != 0 {
                if let Some(lp) = macos_libpcap::get() {
                    (lp.breakloop)(raw as *mut std::ffi::c_void);
                }
            }
        }
        // Final Drop of Arc<PcapHandleEntry> invokes (lp.close) once any in-flight call finishes.
        drop(entry);
    }
}

pub unsafe extern "win64" fn pcap_breakloop(pcap: usize) {
    let Some(entry) = get_handle(pcap) else {
        return;
    };
    entry.break_loop.store(true, Ordering::SeqCst);
    #[cfg(target_os = "macos")]
    {
        let raw = entry.live_raw.load(Ordering::Acquire);
        if raw != 0 {
            if let Some(lp) = macos_libpcap::get() {
                (lp.breakloop)(raw as *mut std::ffi::c_void);
            }
        }
    }
}

pub unsafe extern "win64" fn pcap_compile(
    pcap: usize,
    fp: *mut BpfProgram,
    str_ptr: *const u8,
    optimize: i32,
    netmask: u32,
) -> i32 {
    if fp.is_null() {
        return PCAP_ERROR;
    }
    let expr = read_cstr(str_ptr).unwrap_or_default();
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let (linktype, snaplen) = {
        let h = entry.inner.lock().unwrap();
        (h.linktype, h.snaplen)
    };

    match compile_filter_expr(linktype, snaplen, &expr, optimize, netmask) {
        Ok(insns) => {
            let count = insns.len();
            let buf = if count > 0 {
                let p = libc::malloc(count * std::mem::size_of::<BpfInsn>()) as *mut BpfInsn;
                if p.is_null() {
                    return PCAP_ERROR;
                }
                for (i, item) in insns.iter().enumerate() {
                    ptr::write_unaligned(p.add(i), *item);
                }
                p
            } else {
                ptr::null_mut()
            };
            ptr::write_unaligned(
                fp,
                BpfProgram {
                    bf_len: count as u32,
                    _pad: 0,
                    bf_insns: buf,
                },
            );
            0
        }
        Err(msg) => {
            entry.inner.lock().unwrap().set_err(&msg);
            PCAP_ERROR
        }
    }
}

pub unsafe extern "win64" fn pcap_compile_nopcap(
    snaplen_arg: i32,
    linktype_arg: i32,
    program: *mut BpfProgram,
    buf: *const u8,
    optimize: i32,
    mask: u32,
) -> i32 {
    let dead = pcap_open_dead(linktype_arg, snaplen_arg);
    if dead == 0 {
        return PCAP_ERROR;
    }
    let rc = pcap_compile(dead, program, buf, optimize, mask);
    pcap_close(dead);
    rc
}

pub unsafe extern "win64" fn pcap_freecode(fp: *mut BpfProgram) {
    if fp.is_null() {
        return;
    }
    let prog = ptr::read_unaligned(fp);
    if !prog.bf_insns.is_null() {
        libc::free(prog.bf_insns as *mut libc::c_void);
    }
    ptr::write_unaligned(
        fp,
        BpfProgram {
            bf_len: 0,
            _pad: 0,
            bf_insns: ptr::null_mut(),
        },
    );
}

pub unsafe extern "win64" fn pcap_setfilter(pcap: usize, fp: *mut BpfProgram) -> i32 {
    if fp.is_null() {
        return PCAP_ERROR;
    }
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let prog = ptr::read_unaligned(fp);
    let mut insns = Vec::with_capacity(prog.bf_len as usize);
    if prog.bf_len > 0 {
        if prog.bf_insns.is_null() {
            return PCAP_ERROR;
        }
        for i in 0..prog.bf_len as usize {
            insns.push(ptr::read_unaligned(prog.bf_insns.add(i)));
        }
        if !validate_bpf_program(&insns) {
            entry.inner.lock().unwrap().set_err("Invalid BPF program");
            return PCAP_ERROR;
        }
    }

    let mut h = entry.inner.lock().unwrap();
    if !h.is_activated() {
        return PCAP_ERROR_NOT_ACTIVATED;
    }

    #[cfg(target_os = "macos")]
    if let PcapKind::LiveMacos { raw } = h.kind {
        if let Some(lp) = macos_libpcap::get() {
            let mut aligned_prog = BpfProgram {
                bf_len: insns.len() as u32,
                _pad: 0,
                bf_insns: if insns.is_empty() {
                    ptr::null_mut()
                } else {
                    insns.as_mut_ptr()
                },
            };
            let rc = (lp.setfilter)(raw as *mut std::ffi::c_void, &mut aligned_prog);
            if rc != 0 {
                return rc;
            }
        }
    }

    h.filter = Some(insns);
    0
}

pub unsafe extern "win64" fn pcap_offline_filter(
    fp: *const BpfProgram,
    h: *const PcapPkthdrWin32,
    pkt: *const u8,
) -> i32 {
    if h.is_null() {
        return 0;
    }
    let hdr = ptr::read_unaligned(h);
    if fp.is_null() {
        return hdr.caplen as i32;
    }
    let prog = ptr::read_unaligned(fp);
    bpf_filter(prog.bf_insns, pkt, hdr.len, hdr.caplen) as i32
}

pub unsafe extern "win64" fn bpf_validate(f: *const BpfInsn, len: i32) -> i32 {
    if f.is_null() || len <= 0 || len > 4096 {
        return 0;
    }
    let mut insns = Vec::with_capacity(len as usize);
    for i in 0..len as usize {
        insns.push(ptr::read_unaligned(f.add(i)));
    }
    i32::from(validate_bpf_program(&insns))
}

pub unsafe extern "win64" fn bpf_filter(
    pc: *const BpfInsn,
    p: *const u8,
    wirelen: u32,
    buflen: u32,
) -> u32 {
    if pc.is_null() {
        return u32::MAX;
    }
    // Read instructions up to a BPF_RET or bounded safety limit (4096).
    let mut insns = Vec::new();
    let max_insns = 4096usize;
    let mut farthest = 0usize;
    for i in 0..max_insns {
        let cur = ptr::read_unaligned(pc.add(i));
        let class = cur.code & BPF_CLASS_MASK;
        if class == BPF_JMP {
            let op = cur.code & BPF_OP_MASK;
            if op == BPF_JA {
                let t = (i + 1).saturating_add(cur.k as usize);
                if t > farthest && t < max_insns {
                    farthest = t;
                }
            } else {
                let tt = i + 1 + cur.jt as usize;
                let ft = i + 1 + cur.jf as usize;
                if tt > farthest && tt < max_insns {
                    farthest = tt;
                }
                if ft > farthest && ft < max_insns {
                    farthest = ft;
                }
            }
        }
        insns.push(cur);
        if class == BPF_RET && i >= farthest {
            break;
        }
    }
    let slice: &[u8] = if p.is_null() || buflen == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(p, buflen as usize)
    };
    run_bpf_program(&insns, slice, wirelen)
}

thread_local! {
    static BPF_IMAGE_BUF: RefCell<[u8; 128]> = const { RefCell::new([0u8; 128]) };
    static STATUS_ERR_BUF: RefCell<[u8; 64]> = const { RefCell::new([0u8; 64]) };
    static DLT_DESC_BUF: RefCell<[u8; 64]> = const { RefCell::new([0u8; 64]) };
}

pub unsafe extern "win64" fn bpf_image(p: *const BpfInsn, n: i32) -> *const u8 {
    if p.is_null() {
        return b"(null)\0".as_ptr();
    }
    let insn = ptr::read_unaligned(p);
    let text = format!(
        "({:03}) 0x{:04x} jt={} jf={} k=0x{:08x}",
        n, insn.code, insn.jt, insn.jf, insn.k
    );
    BPF_IMAGE_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        let bytes = text.as_bytes();
        let copy_len = bytes.len().min(buf.len() - 1);
        buf[..copy_len].copy_from_slice(&bytes[..copy_len]);
        buf[copy_len] = 0;
        buf.as_ptr()
    })
}

pub unsafe extern "win64" fn bpf_dump(_p: *const BpfProgram, _option: i32) {}

pub unsafe extern "win64" fn pcap_datalink(pcap: usize) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let h = entry.inner.lock().unwrap();
    if h.is_activated() {
        h.linktype
    } else {
        PCAP_ERROR_NOT_ACTIVATED
    }
}

pub unsafe extern "win64" fn pcap_datalink_ext(pcap: usize) -> i32 {
    pcap_datalink(pcap)
}

pub unsafe extern "win64" fn pcap_set_datalink(pcap: usize, dlt: i32) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let mut h = entry.inner.lock().unwrap();
    if !h.is_activated() {
        return PCAP_ERROR_NOT_ACTIVATED;
    }
    h.linktype = dlt;
    0
}

pub unsafe extern "win64" fn pcap_list_datalinks(pcap: usize, dlt_buf: *mut *mut i32) -> i32 {
    if dlt_buf.is_null() {
        return PCAP_ERROR;
    }
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let link = {
        let h = entry.inner.lock().unwrap();
        if h.is_activated() {
            h.linktype
        } else {
            return PCAP_ERROR_NOT_ACTIVATED;
        }
    };
    let arr = libc::malloc(std::mem::size_of::<i32>()) as *mut i32;
    if arr.is_null() {
        return PCAP_ERROR;
    }
    ptr::write_unaligned(arr, link);
    ptr::write_unaligned(dlt_buf, arr);
    1
}

pub unsafe extern "win64" fn pcap_free_datalinks(dlt_list: *mut i32) {
    if !dlt_list.is_null() {
        libc::free(dlt_list as *mut libc::c_void);
    }
}

pub unsafe extern "win64" fn pcap_datalink_name_to_val(name: *const u8) -> i32 {
    let Some(s) = read_cstr(name) else {
        return PCAP_ERROR;
    };
    let upper = s.to_ascii_uppercase();
    let stripped = upper.strip_prefix("DLT_").unwrap_or(&upper);
    for entry in DLT_TABLE {
        let ename = std::str::from_utf8(&entry.name[..entry.name.len() - 1]).unwrap_or("");
        if ename.eq_ignore_ascii_case(stripped) {
            return entry.val;
        }
    }
    PCAP_ERROR
}

pub unsafe extern "win64" fn pcap_datalink_val_to_name(dlt: i32) -> *const u8 {
    for entry in DLT_TABLE {
        if entry.val == dlt {
            return entry.name.as_ptr();
        }
    }
    ptr::null()
}

pub unsafe extern "win64" fn pcap_datalink_val_to_description(dlt: i32) -> *const u8 {
    for entry in DLT_TABLE {
        if entry.val == dlt {
            return entry.desc.as_ptr();
        }
    }
    ptr::null()
}

pub unsafe extern "win64" fn pcap_datalink_val_to_description_or_dlt(dlt: i32) -> *const u8 {
    let p = pcap_datalink_val_to_description(dlt);
    if !p.is_null() {
        return p;
    }
    let text = format!("DLT {dlt}");
    DLT_DESC_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        let bytes = text.as_bytes();
        let n = bytes.len().min(buf.len() - 1);
        buf[..n].copy_from_slice(&bytes[..n]);
        buf[n] = 0;
        buf.as_ptr()
    })
}

pub unsafe extern "win64" fn pcap_list_tstamp_types(pcap: usize, typesp: *mut *mut i32) -> i32 {
    if typesp.is_null() || get_handle(pcap).is_none() {
        return PCAP_ERROR;
    }
    let arr = libc::malloc(std::mem::size_of::<i32>()) as *mut i32;
    if arr.is_null() {
        return PCAP_ERROR;
    }
    ptr::write_unaligned(arr, PCAP_TSTAMP_HOST);
    ptr::write_unaligned(typesp, arr);
    1
}

pub unsafe extern "win64" fn pcap_free_tstamp_types(types: *mut i32) {
    if !types.is_null() {
        libc::free(types as *mut libc::c_void);
    }
}

pub unsafe extern "win64" fn pcap_tstamp_type_name_to_val(name: *const u8) -> i32 {
    let Some(s) = read_cstr(name) else {
        return PCAP_ERROR;
    };
    for entry in TSTAMP_TABLE {
        let ename = std::str::from_utf8(&entry.name[..entry.name.len() - 1]).unwrap_or("");
        if ename.eq_ignore_ascii_case(&s) {
            return entry.val;
        }
    }
    PCAP_ERROR
}

pub unsafe extern "win64" fn pcap_tstamp_type_val_to_name(tstamp_type: i32) -> *const u8 {
    for entry in TSTAMP_TABLE {
        if entry.val == tstamp_type {
            return entry.name.as_ptr();
        }
    }
    ptr::null()
}

pub unsafe extern "win64" fn pcap_tstamp_type_val_to_description(tstamp_type: i32) -> *const u8 {
    for entry in TSTAMP_TABLE {
        if entry.val == tstamp_type {
            return entry.desc.as_ptr();
        }
    }
    ptr::null()
}

pub unsafe extern "win64" fn pcap_geterr(pcap: usize) -> *const u8 {
    let Some(entry) = get_handle(pcap) else {
        return ptr::null();
    };
    let h = entry.inner.lock().unwrap();
    h.errbuf.as_ptr()
}

pub unsafe extern "win64" fn pcap_perror(_pcap: usize, _prefix: *const u8) {}

pub unsafe extern "win64" fn pcap_statustostr(status: i32) -> *const u8 {
    match status {
        0 => b"Success\0".as_ptr(),
        PCAP_WARNING => b"Generic warning\0".as_ptr(),
        PCAP_WARNING_PROMISC_NOTSUP => b"That device doesn't support promiscuous mode\0".as_ptr(),
        PCAP_WARNING_TSTAMP_TYPE_NOTSUP => b"That type of time stamp is not supported by that device\0".as_ptr(),
        PCAP_ERROR => b"Generic error\0".as_ptr(),
        PCAP_ERROR_BREAK => b"Loop terminated by pcap_breakloop\0".as_ptr(),
        PCAP_ERROR_NOT_ACTIVATED => b"The pcap_t has not been activated\0".as_ptr(),
        PCAP_ERROR_ACTIVATED => b"The setting can't be changed after the pcap_t is activated\0".as_ptr(),
        PCAP_ERROR_NO_SUCH_DEVICE => b"No such device exists\0".as_ptr(),
        PCAP_ERROR_RFMON_NOTSUP => b"That device doesn't support monitor mode\0".as_ptr(),
        PCAP_ERROR_NOT_RFMON => b"That operation is supported only in monitor mode\0".as_ptr(),
        PCAP_ERROR_PERM_DENIED => b"You don't have permission to capture on that device\0".as_ptr(),
        PCAP_ERROR_IFACE_NOT_UP => b"That device is not up\0".as_ptr(),
        PCAP_ERROR_CANTSET_TSTAMP_TYPE => b"This device doesn't support setting the time stamp type\0".as_ptr(),
        PCAP_ERROR_PROMISC_PERM_DENIED => b"You don't have permission to capture in promiscuous mode on that device\0".as_ptr(),
        PCAP_ERROR_TSTAMP_PRECISION_NOTSUP => b"The requested time stamp precision is not supported\0".as_ptr(),
        other => {
            let text = format!("Unknown error: {other}");
            STATUS_ERR_BUF.with(|cell| {
                let mut buf = cell.borrow_mut();
                let bytes = text.as_bytes();
                let n = bytes.len().min(buf.len() - 1);
                buf[..n].copy_from_slice(&bytes[..n]);
                buf[n] = 0;
                buf.as_ptr()
            })
        }
    }
}

pub unsafe extern "win64" fn pcap_strerror(error: i32) -> *const u8 {
    let p = libc::strerror(error);
    if p.is_null() {
        b"Unknown error\0".as_ptr()
    } else {
        p as *const u8
    }
}

pub unsafe extern "win64" fn pcap_snapshot(pcap: usize) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let h = entry.inner.lock().unwrap();
    if h.is_activated() {
        h.snaplen
    } else {
        PCAP_ERROR_NOT_ACTIVATED
    }
}

pub unsafe extern "win64" fn pcap_bufsize(pcap: usize) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let sz = entry.inner.lock().unwrap().bufsize;
    sz
}

pub unsafe extern "win64" fn pcap_can_set_rfmon(pcap: usize) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let h = entry.inner.lock().unwrap();
    if !h.is_activated() {
        0
    } else {
        PCAP_ERROR_ACTIVATED
    }
}

pub unsafe extern "win64" fn pcap_get_airpcap_handle(_pcap: usize) -> usize {
    0
}

pub unsafe extern "win64" fn pcap_get_tstamp_precision(pcap: usize) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let prec = entry.inner.lock().unwrap().tstamp_precision;
    prec
}

pub unsafe extern "win64" fn pcap_major_version(pcap: usize) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let h = entry.inner.lock().unwrap();
    match h.kind {
        PcapKind::Offline { version_major, .. } => version_major as i32,
        _ => 2,
    }
}

pub unsafe extern "win64" fn pcap_minor_version(pcap: usize) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let h = entry.inner.lock().unwrap();
    match h.kind {
        PcapKind::Offline { version_minor, .. } => version_minor as i32,
        _ => 4,
    }
}

pub unsafe extern "win64" fn pcap_is_swapped(pcap: usize) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let h = entry.inner.lock().unwrap();
    match h.kind {
        PcapKind::Offline { swapped, .. } => i32::from(swapped),
        _ => 0,
    }
}

pub unsafe extern "win64" fn pcap_stats(pcap: usize, ps: *mut PcapStatWin32) -> i32 {
    if ps.is_null() {
        return PCAP_ERROR;
    }
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let h = entry.inner.lock().unwrap();
    if !h.is_activated() {
        return PCAP_ERROR_NOT_ACTIVATED;
    }
    ptr::write_unaligned(ps, h.stats);
    0
}

pub unsafe extern "win64" fn pcap_stats_ex(pcap: usize, pcap_stat_size: *mut i32) -> *mut PcapStatWin32 {
    if !pcap_stat_size.is_null() {
        ptr::write_unaligned(pcap_stat_size, std::mem::size_of::<PcapStatWin32>() as i32);
    }
    let Some(entry) = get_handle(pcap) else {
        return ptr::null_mut();
    };
    let stats = entry.inner.lock().unwrap().stats;
    let out = libc::malloc(std::mem::size_of::<PcapStatWin32>()) as *mut PcapStatWin32;
    if !out.is_null() {
        ptr::write_unaligned(out, stats);
    }
    out
}

pub unsafe extern "win64" fn pcap_set_buffer_size(pcap: usize, size: i32) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let mut h = entry.inner.lock().unwrap();
    if h.is_activated() {
        return PCAP_ERROR_ACTIVATED;
    }
    if size > 0 {
        h.bufsize = size;
    }
    0
}

pub unsafe extern "win64" fn pcap_setbuff(pcap: usize, dim: i32) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let mut h = entry.inner.lock().unwrap();
    if dim > 0 {
        h.bufsize = dim;
    }
    0
}

pub unsafe extern "win64" fn pcap_set_immediate_mode(pcap: usize, mode: i32) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let mut h = entry.inner.lock().unwrap();
    if h.is_activated() {
        return PCAP_ERROR_ACTIVATED;
    }
    h.immediate = mode;
    0
}

pub unsafe extern "win64" fn pcap_set_promisc(pcap: usize, promisc: i32) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let mut h = entry.inner.lock().unwrap();
    if h.is_activated() {
        return PCAP_ERROR_ACTIVATED;
    }
    h.promisc = promisc;
    0
}

pub unsafe extern "win64" fn pcap_set_rfmon(pcap: usize, rfmon: i32) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let mut h = entry.inner.lock().unwrap();
    if h.is_activated() {
        return PCAP_ERROR_ACTIVATED;
    }
    h.rfmon = rfmon;
    0
}

pub unsafe extern "win64" fn pcap_set_snaplen(pcap: usize, snaplen: i32) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let mut h = entry.inner.lock().unwrap();
    if h.is_activated() {
        return PCAP_ERROR_ACTIVATED;
    }
    if snaplen > 0 {
        h.snaplen = snaplen;
    }
    0
}

pub unsafe extern "win64" fn pcap_set_timeout(pcap: usize, to_ms: i32) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let mut h = entry.inner.lock().unwrap();
    if h.is_activated() {
        return PCAP_ERROR_ACTIVATED;
    }
    h.timeout_ms = to_ms;
    0
}

pub unsafe extern "win64" fn pcap_set_tstamp_precision(pcap: usize, precision: i32) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let mut h = entry.inner.lock().unwrap();
    if h.is_activated() {
        return PCAP_ERROR_ACTIVATED;
    }
    if precision != PCAP_TSTAMP_PRECISION_MICRO && precision != PCAP_TSTAMP_PRECISION_NANO {
        return PCAP_ERROR_TSTAMP_PRECISION_NOTSUP;
    }
    h.tstamp_precision = precision;
    0
}

pub unsafe extern "win64" fn pcap_set_tstamp_type(pcap: usize, tstamp_type: i32) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let mut h = entry.inner.lock().unwrap();
    if h.is_activated() {
        return PCAP_ERROR_ACTIVATED;
    }
    if tstamp_type != PCAP_TSTAMP_HOST {
        return PCAP_WARNING_TSTAMP_TYPE_NOTSUP;
    }
    h.tstamp_type = tstamp_type;
    0
}

pub unsafe extern "win64" fn pcap_setnonblock(pcap: usize, nonblock: i32, errbuf: *mut u8) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        write_errbuf(errbuf, "Invalid pcap handle");
        return PCAP_ERROR;
    };
    let mut h = entry.inner.lock().unwrap();
    #[cfg(target_os = "macos")]
    if let PcapKind::LiveMacos { raw } = h.kind {
        if let Some(lp) = macos_libpcap::get() {
            let rc = (lp.setnonblock)(raw as *mut std::ffi::c_void, nonblock, errbuf);
            if rc == 0 {
                h.nonblock = i32::from(nonblock != 0);
            }
            return rc;
        }
    }
    h.nonblock = i32::from(nonblock != 0);
    0
}

pub unsafe extern "win64" fn pcap_getnonblock(pcap: usize, errbuf: *mut u8) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        write_errbuf(errbuf, "Invalid pcap handle");
        return PCAP_ERROR;
    };
    let h = entry.inner.lock().unwrap();
    #[cfg(target_os = "macos")]
    if let PcapKind::LiveMacos { raw } = h.kind {
        if let Some(lp) = macos_libpcap::get() {
            return (lp.getnonblock)(raw as *mut std::ffi::c_void, errbuf);
        }
    }
    h.nonblock
}

pub unsafe extern "win64" fn pcap_setdirection(pcap: usize, _d: i32) -> i32 {
    if get_handle(pcap).is_some() { 0 } else { PCAP_ERROR }
}

pub unsafe extern "win64" fn pcap_setmintocopy(pcap: usize, _size: i32) -> i32 {
    if get_handle(pcap).is_some() { 0 } else { PCAP_ERROR }
}

pub unsafe extern "win64" fn pcap_setmode(pcap: usize, _mode: i32) -> i32 {
    if get_handle(pcap).is_some() { 0 } else { PCAP_ERROR }
}

pub unsafe extern "win64" fn pcap_setuserbuffer(pcap: usize, _size: i32) -> i32 {
    if get_handle(pcap).is_some() { 0 } else { PCAP_ERROR }
}

pub unsafe extern "win64" fn pcap_setsampling(_pcap: usize) -> *mut u8 {
    ptr::null_mut()
}

pub unsafe extern "win64" fn pcap_next_ex(
    pcap: usize,
    pkt_header: *mut *const PcapPkthdrWin32,
    pkt_data: *mut *const u8,
) -> i32 {
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    if entry.break_loop.swap(false, Ordering::SeqCst) {
        return PCAP_ERROR_BREAK;
    }

    // For live macOS capture, release both the global handle table lock and the
    // per-handle state mutex before invoking blocking libpcap `next_ex`, so
    // `pcap_breakloop` and all other handles never stall or deadlock.
    #[cfg(target_os = "macos")]
    {
        let raw = entry.live_raw.load(Ordering::Acquire);
        if raw != 0 {
            let Some(lp) = macos_libpcap::get() else {
                return PCAP_ERROR;
            };
            let _io_guard = entry.live_io_lock.lock().unwrap();
            if entry.break_loop.swap(false, Ordering::SeqCst) {
                return PCAP_ERROR_BREAK;
            }
            let mut dhdr: *mut macos_libpcap::DarwinPcapPkthdr = ptr::null_mut();
            let mut ddata: *const u8 = ptr::null();
            let rc = (lp.next_ex)(raw as *mut std::ffi::c_void, &mut dhdr, &mut ddata);
            if rc == 1 && !dhdr.is_null() && !ddata.is_null() {
                let kh = ptr::read_unaligned(dhdr);
                let mut h = entry.inner.lock().unwrap();
                h.last_pkt.clear();
                h.last_pkt.extend_from_slice(std::slice::from_raw_parts(ddata, kh.caplen as usize));
                *h.last_hdr = PcapPkthdrWin32 {
                    ts: PcapTimevalWin32 {
                        tv_sec: kh.ts.tv_sec as i32,
                        tv_usec: kh.ts.tv_usec,
                    },
                    caplen: kh.caplen,
                    len: kh.len,
                };
                h.stats.ps_recv = h.stats.ps_recv.wrapping_add(1);
                h.stats.ps_capt = h.stats.ps_capt.wrapping_add(1);
                if !pkt_header.is_null() {
                    ptr::write_unaligned(pkt_header, &*h.last_hdr as *const PcapPkthdrWin32);
                }
                if !pkt_data.is_null() {
                    ptr::write_unaligned(pkt_data, h.last_pkt.as_ptr());
                }
            }
            return rc;
        }
    }

    let mut guard = entry.inner.lock().unwrap();
    let h = &mut *guard;
    match &mut h.kind {
        PcapKind::Unactivated { .. } => PCAP_ERROR_NOT_ACTIVATED,
        PcapKind::Dead => {
            h.set_err("Cannot read packets from a dead pcap handle");
            PCAP_ERROR
        }
        PcapKind::Offline {
            file,
            swapped,
            nano,
            ..
        } => {
            let swapped = *swapped;
            let nano = *nano;
            loop {
                let mut rec = [0u8; 16];
                match file.read_exact(&mut rec) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return PCAP_ERROR_BREAK,
                    Err(e) => {
                        h.set_err(&format!("Read error: {e}"));
                        return PCAP_ERROR;
                    }
                }
                let r32 = |o: usize| {
                    if swapped {
                        u32::from_be_bytes([rec[o], rec[o + 1], rec[o + 2], rec[o + 3]])
                    } else {
                        u32::from_le_bytes([rec[o], rec[o + 1], rec[o + 2], rec[o + 3]])
                    }
                };
                let tv_sec = r32(0) as i32;
                let mut tv_sub = r32(4);
                if nano && h.tstamp_precision == PCAP_TSTAMP_PRECISION_MICRO {
                    tv_sub /= 1000;
                } else if !nano && h.tstamp_precision == PCAP_TSTAMP_PRECISION_NANO {
                    tv_sub = tv_sub.saturating_mul(1000);
                }
                let caplen = r32(8);
                let origlen = r32(12);
                if caplen > 16 * 1024 * 1024 {
                    h.set_err("Corrupt packet length in capture file");
                    return PCAP_ERROR;
                }
                h.last_pkt.resize(caplen as usize, 0);
                if file.read_exact(&mut h.last_pkt).is_err() {
                    h.set_err("Truncated packet data in capture file");
                    return PCAP_ERROR;
                }
                if let Some(ref prog) = h.filter {
                    let keep = run_bpf_program(prog, &h.last_pkt, origlen);
                    if keep == 0 {
                        continue;
                    }
                }
                h.stats.ps_recv = h.stats.ps_recv.wrapping_add(1);
                h.stats.ps_capt = h.stats.ps_capt.wrapping_add(1);
                *h.last_hdr = PcapPkthdrWin32 {
                    ts: PcapTimevalWin32 {
                        tv_sec,
                        tv_usec: tv_sub as i32,
                    },
                    caplen,
                    len: origlen,
                };
                if !pkt_header.is_null() {
                    ptr::write_unaligned(pkt_header, &*h.last_hdr as *const PcapPkthdrWin32);
                }
                if !pkt_data.is_null() {
                    ptr::write_unaligned(pkt_data, h.last_pkt.as_ptr());
                }
                return 1;
            }
        }
        #[cfg(target_os = "macos")]
        PcapKind::LiveMacos { .. } => PCAP_ERROR,
    }
}

pub unsafe extern "win64" fn pcap_next(pcap: usize, hdr: *mut PcapPkthdrWin32) -> *const u8 {
    let mut hp: *const PcapPkthdrWin32 = ptr::null();
    let mut dp: *const u8 = ptr::null();
    if pcap_next_ex(pcap, &mut hp, &mut dp) == 1 && !hp.is_null() {
        if !hdr.is_null() {
            ptr::write_unaligned(hdr, ptr::read_unaligned(hp));
        }
        dp
    } else {
        ptr::null()
    }
}

pub unsafe extern "win64" fn pcap_dispatch(
    pcap: usize,
    cnt: i32,
    callback: usize,
    user: *mut u8,
) -> i32 {
    if callback == 0 {
        return PCAP_ERROR;
    }
    let mut processed = 0i32;
    while cnt <= 0 || processed < cnt {
        let mut hp: *const PcapPkthdrWin32 = ptr::null();
        let mut dp: *const u8 = ptr::null();
        let rc = pcap_next_ex(pcap, &mut hp, &mut dp);
        if rc == 1 {
            processed += 1;
            crate::call_guest8(callback, user as u64, hp as u64, dp as u64, 0, 0, 0, 0, 0);
        } else if rc == 0 {
            break;
        } else if rc == PCAP_ERROR_BREAK {
            if processed == 0 {
                return PCAP_ERROR_BREAK;
            }
            break;
        } else {
            return rc;
        }
    }
    processed
}

pub unsafe extern "win64" fn pcap_loop(
    pcap: usize,
    cnt: i32,
    callback: usize,
    user: *mut u8,
) -> i32 {
    if callback == 0 {
        return PCAP_ERROR;
    }
    let mut processed = 0i32;
    while cnt <= 0 || processed < cnt {
        let mut hp: *const PcapPkthdrWin32 = ptr::null();
        let mut dp: *const u8 = ptr::null();
        let rc = pcap_next_ex(pcap, &mut hp, &mut dp);
        if rc == 1 {
            processed += 1;
            crate::call_guest8(callback, user as u64, hp as u64, dp as u64, 0, 0, 0, 0, 0);
        } else if rc == 0 {
            continue;
        } else if rc == PCAP_ERROR_BREAK {
            if processed == 0 {
                return PCAP_ERROR_BREAK;
            }
            break;
        } else {
            return rc;
        }
    }
    processed
}

pub unsafe extern "win64" fn pcap_sendpacket(pcap: usize, buf: *const u8, size: i32) -> i32 {
    if buf.is_null() || size < 0 {
        return PCAP_ERROR;
    }
    let Some(entry) = get_handle(pcap) else {
        return PCAP_ERROR;
    };
    let mut h = entry.inner.lock().unwrap();
    #[cfg(target_os = "macos")]
    if let PcapKind::LiveMacos { raw } = h.kind {
        if let Some(lp) = macos_libpcap::get() {
            let rc = (lp.sendpacket)(raw as *mut std::ffi::c_void, buf, size);
            if rc == 0 {
                h.stats.ps_sent = h.stats.ps_sent.wrapping_add(1);
            }
            return rc;
        }
    }
    h.set_err("Sending packets is not supported on this handle");
    PCAP_ERROR
}

pub unsafe extern "win64" fn pcap_inject(pcap: usize, buf: *const u8, size: usize) -> i32 {
    if pcap_sendpacket(pcap, buf, size as i32) == 0 {
        size as i32
    } else {
        PCAP_ERROR
    }
}

pub unsafe extern "win64" fn pcap_dump_open(pcap: usize, fname: *const u8) -> usize {
    let Some(win_path) = read_cstr(fname) else {
        return 0;
    };
    let Some(entry) = get_handle(pcap) else {
        return 0;
    };
    let (linktype, snaplen, nano) = {
        let h = entry.inner.lock().unwrap();
        (h.linktype, h.snaplen, h.tstamp_precision == PCAP_TSTAMP_PRECISION_NANO)
    };

    let host_path = resolve_host_path(&win_path);
    let mut file = match File::create(&host_path).or_else(|_| File::create(&win_path)) {
        Ok(f) => f,
        Err(e) => {
            entry.inner.lock().unwrap().set_err(&format!("Cannot create dump file: {e}"));
            return 0;
        }
    };
    let magic = if nano { PCAP_MAGIC_NANO } else { PCAP_MAGIC_MICRO };
    let mut hdr = [0u8; 24];
    hdr[0..4].copy_from_slice(&magic.to_le_bytes());
    hdr[4..6].copy_from_slice(&2u16.to_le_bytes());
    hdr[6..8].copy_from_slice(&4u16.to_le_bytes());
    hdr[16..20].copy_from_slice(&(snaplen as u32).to_le_bytes());
    hdr[20..24].copy_from_slice(&(linktype as u32).to_le_bytes());
    if file.write_all(&hdr).is_err() {
        return 0;
    }
    alloc_dumper(PcapDumper { file })
}

pub unsafe extern "win64" fn pcap_dump_open_append(pcap: usize, fname: *const u8) -> usize {
    let Some(win_path) = read_cstr(fname) else {
        return 0;
    };
    let host_path = resolve_host_path(&win_path);
    let exists = host_path.exists() || std::path::Path::new(&win_path).exists();
    if !exists {
        return pcap_dump_open(pcap, fname);
    }
    let file = match OpenOptions::new()
        .append(true)
        .open(&host_path)
        .or_else(|_| OpenOptions::new().append(true).open(&win_path))
    {
        Ok(f) => f,
        Err(_) => return 0,
    };
    alloc_dumper(PcapDumper { file })
}

pub unsafe extern "win64" fn pcap_dump(user: usize, h: *const PcapPkthdrWin32, sp: *const u8) {
    if h.is_null() || sp.is_null() {
        return;
    }
    let hdr = ptr::read_unaligned(h);
    let mut guard = dumpers().lock().unwrap();
    let Some(d) = guard.get_mut(&user) else {
        return;
    };
    let mut rec = [0u8; 16];
    rec[0..4].copy_from_slice(&(hdr.ts.tv_sec as u32).to_le_bytes());
    rec[4..8].copy_from_slice(&(hdr.ts.tv_usec as u32).to_le_bytes());
    rec[8..12].copy_from_slice(&hdr.caplen.to_le_bytes());
    rec[12..16].copy_from_slice(&hdr.len.to_le_bytes());
    let _ = d.file.write_all(&rec);
    if hdr.caplen > 0 {
        let data = std::slice::from_raw_parts(sp, hdr.caplen as usize);
        let _ = d.file.write_all(data);
    }
}

pub unsafe extern "win64" fn pcap_dump_flush(dumper: usize) -> i32 {
    let mut guard = dumpers().lock().unwrap();
    match guard.get_mut(&dumper) {
        Some(d) => {
            if d.file.flush().is_ok() {
                0
            } else {
                PCAP_ERROR
            }
        }
        None => PCAP_ERROR,
    }
}

pub unsafe extern "win64" fn pcap_dump_ftell(dumper: usize) -> i32 {
    pcap_dump_ftell64(dumper) as i32
}

pub unsafe extern "win64" fn pcap_dump_ftell64(dumper: usize) -> i64 {
    let mut guard = dumpers().lock().unwrap();
    match guard.get_mut(&dumper) {
        Some(d) => d.file.seek(SeekFrom::Current(0)).map(|p| p as i64).unwrap_or(-1),
        None => -1,
    }
}

pub unsafe extern "win64" fn pcap_dump_close(dumper: usize) {
    if let Some(mut d) = dumpers().lock().unwrap().remove(&dumper) {
        let _ = d.file.flush();
    }
}

pub unsafe extern "win64" fn pcap_dump_file(_dumper: usize) -> usize {
    0
}

pub unsafe extern "win64" fn pcap_dump_hopen(_pcap: usize, _osfd: isize) -> usize {
    0
}

pub unsafe extern "win64" fn pcap_file(_pcap: usize) -> usize {
    0
}

pub unsafe extern "win64" fn pcap_fileno(_pcap: usize) -> i32 {
    -1
}

pub unsafe extern "win64" fn pcap_getevent(_pcap: usize) -> usize {
    0
}

pub unsafe extern "win64" fn pcap_live_dump(_pcap: usize, _filename: *const u8, _maxsize: i32, _maxpacks: i32) -> i32 {
    PCAP_ERROR
}

pub unsafe extern "win64" fn pcap_live_dump_ended(_pcap: usize, _sync: i32) -> i32 {
    PCAP_ERROR
}

pub unsafe extern "win64" fn pcap_oid_get_request(_pcap: usize, _oid: u32, _data: *mut u8, _len: *mut usize) -> i32 {
    PCAP_ERROR
}

pub unsafe extern "win64" fn pcap_oid_set_request(_pcap: usize, _oid: u32, _data: *const u8, _len: *mut usize) -> i32 {
    PCAP_ERROR
}

pub unsafe extern "win64" fn pcap_sendqueue_alloc(memsize: u32) -> *mut PcapSendQueue {
    let q = libc::malloc(std::mem::size_of::<PcapSendQueue>()) as *mut PcapSendQueue;
    if q.is_null() {
        return ptr::null_mut();
    }
    let buf = if memsize > 0 {
        libc::malloc(memsize as usize) as *mut u8
    } else {
        ptr::null_mut()
    };
    if memsize > 0 && buf.is_null() {
        libc::free(q as *mut libc::c_void);
        return ptr::null_mut();
    }
    ptr::write_unaligned(
        q,
        PcapSendQueue {
            maxlen: memsize,
            len: 0,
            buffer: buf,
        },
    );
    q
}

pub unsafe extern "win64" fn pcap_sendqueue_destroy(queue: *mut PcapSendQueue) {
    if queue.is_null() {
        return;
    }
    let q = ptr::read_unaligned(queue);
    if !q.buffer.is_null() {
        libc::free(q.buffer as *mut libc::c_void);
    }
    libc::free(queue as *mut libc::c_void);
}

pub unsafe extern "win64" fn pcap_sendqueue_queue(
    queue: *mut PcapSendQueue,
    pkt_header: *const PcapPkthdrWin32,
    pkt_data: *const u8,
) -> i32 {
    if queue.is_null() || pkt_header.is_null() || pkt_data.is_null() {
        return -1;
    }
    let mut q = ptr::read_unaligned(queue);
    let hdr = ptr::read_unaligned(pkt_header);
    let hdr_sz = std::mem::size_of::<PcapPkthdrWin32>() as u32;
    let Some(needed) = hdr_sz.checked_add(hdr.caplen) else {
        return -1;
    };
    let Some(new_len) = q.len.checked_add(needed) else {
        return -1;
    };
    if new_len > q.maxlen || q.buffer.is_null() {
        return -1;
    }
    let dst = q.buffer.add(q.len as usize);
    ptr::write_unaligned(dst as *mut PcapPkthdrWin32, hdr);
    ptr::copy_nonoverlapping(pkt_data, dst.add(hdr_sz as usize), hdr.caplen as usize);
    q.len = new_len;
    ptr::write_unaligned(queue, q);
    0
}

pub unsafe extern "win64" fn pcap_sendqueue_transmit(
    pcap: usize,
    queue: *mut PcapSendQueue,
    _sync: i32,
) -> u32 {
    if queue.is_null() {
        return 0;
    }
    let q = ptr::read_unaligned(queue);
    if q.buffer.is_null() {
        return 0;
    }
    let mut off = 0u32;
    let hdr_sz = std::mem::size_of::<PcapPkthdrWin32>() as u32;
    while let Some(pkt_start) = off.checked_add(hdr_sz) {
        if pkt_start > q.len {
            break;
        }
        let hdr = ptr::read_unaligned(q.buffer.add(off as usize) as *const PcapPkthdrWin32);
        let Some(pkt_end) = pkt_start.checked_add(hdr.caplen) else {
            break;
        };
        if pkt_end > q.len || hdr.caplen > i32::MAX as u32 {
            break;
        }
        if pcap_sendpacket(pcap, q.buffer.add(pkt_start as usize), hdr.caplen as i32) != 0 {
            break;
        }
        off = pkt_end;
    }
    off
}

thread_local! {
    static ETHER_BUF: RefCell<[u8; 6]> = const { RefCell::new([0u8; 6]) };
}

pub unsafe extern "win64" fn pcap_ether_aton(s: *const u8) -> *const u8 {
    let Some(text) = read_cstr(s) else {
        return ptr::null();
    };
    let parts: Vec<&str> = text.split(':').collect();
    if parts.len() != 6 {
        return ptr::null();
    }
    let mut mac = [0u8; 6];
    for (i, part) in parts.iter().enumerate() {
        let Ok(v) = u8::from_str_radix(part, 16) else {
            return ptr::null();
        };
        mac[i] = v;
    }
    ETHER_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        *buf = mac;
        buf.as_ptr()
    })
}

pub unsafe extern "win64" fn pcap_ether_hostton(_name: *const u8) -> *const u8 {
    ptr::null()
}

pub unsafe extern "win64" fn pcap_next_etherent(_fp: usize) -> *const u8 {
    ptr::null()
}

pub unsafe extern "win64" fn pcap_remoteact_accept(
    _address: *const u8,
    _port: *const u8,
    _hostlist: *const u8,
    _connectinghost: *mut u8,
    _auth: *mut u8,
    errbuf: *mut u8,
) -> isize {
    write_errbuf(errbuf, "Remote capture daemon not supported");
    -1
}

pub unsafe extern "win64" fn pcap_remoteact_accept_ex(
    _address: *const u8,
    _port: *const u8,
    _hostlist: *const u8,
    _connectinghost: *mut u8,
    _auth: *mut u8,
    _uses_ssl: i32,
    errbuf: *mut u8,
) -> isize {
    write_errbuf(errbuf, "Remote capture daemon not supported");
    -1
}

pub unsafe extern "win64" fn pcap_remoteact_list(_hostlist: *mut u8, _sep: u8, _size: i32, errbuf: *mut u8) -> i32 {
    write_errbuf(errbuf, "Remote capture daemon not supported");
    PCAP_ERROR
}

pub unsafe extern "win64" fn pcap_remoteact_close(_host: *const u8, errbuf: *mut u8) -> i32 {
    write_errbuf(errbuf, "Remote capture daemon not supported");
    PCAP_ERROR
}

pub unsafe extern "win64" fn pcap_remoteact_cleanup() {}

pub static EXTRA_EXPORTS: &[Export] = &[
    Export {
        name: "pcap_version",
        ptr: crate::Ptr(PCAP_VERSION_STR.as_ptr() as *const ()),
    },
    Export {
        name: "eproto_db",
        ptr: crate::Ptr(EPROTO_DB.as_ptr() as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[];

#[cfg(test)]
mod tests {
    use super::*;

    fn make_eth_ipv4_tcp(src_ip: [u8; 4], dst_ip: [u8; 4], sport: u16, dport: u16) -> Vec<u8> {
        let mut pkt = vec![0u8; 54];
        // Ethernet header: dst MAC, src MAC, EtherType 0x0800 (IPv4)
        pkt[12] = 0x08;
        pkt[13] = 0x00;
        // IPv4 header: ver=4, ihl=5 (20 bytes)
        pkt[14] = 0x45;
        pkt[16..18].copy_from_slice(&40u16.to_be_bytes());
        pkt[22] = 64; // TTL
        pkt[23] = 6; // TCP
        pkt[26..30].copy_from_slice(&src_ip);
        pkt[30..34].copy_from_slice(&dst_ip);
        // TCP header at offset 34
        pkt[34..36].copy_from_slice(&sport.to_be_bytes());
        pkt[36..38].copy_from_slice(&dport.to_be_bytes());
        pkt
    }

    fn make_eth_ipv4_udp(src_ip: [u8; 4], dst_ip: [u8; 4], sport: u16, dport: u16) -> Vec<u8> {
        let mut pkt = vec![0u8; 42];
        pkt[12] = 0x08;
        pkt[13] = 0x00;
        pkt[14] = 0x45;
        pkt[16..18].copy_from_slice(&28u16.to_be_bytes());
        pkt[22] = 64;
        pkt[23] = 17; // UDP
        pkt[26..30].copy_from_slice(&src_ip);
        pkt[30..34].copy_from_slice(&dst_ip);
        pkt[34..36].copy_from_slice(&sport.to_be_bytes());
        pkt[36..38].copy_from_slice(&dport.to_be_bytes());
        pkt
    }

    #[test]
    fn exports_present_in_wpcap_table() {
        for sym in [
            "pcap_lib_version",
            "pcap_findalldevs",
            "pcap_findalldevs_ex",
            "pcap_freealldevs",
            "pcap_open_dead",
            "pcap_open_live",
            "pcap_close",
            "pcap_compile",
            "pcap_freecode",
            "pcap_setfilter",
            "pcap_datalink",
            "pcap_datalink_name_to_val",
            "pcap_datalink_val_to_name",
            "pcap_datalink_val_to_description",
            "pcap_geterr",
            "pcap_statustostr",
            "bpf_filter",
            "bpf_validate",
            "pcap_version",
            "eproto_db",
        ] {
            assert!(
                crate::lookup("wpcap.dll", sym).is_some(),
                "missing wpcap.dll!{sym}"
            );
        }
    }

    #[test]
    fn test_version_and_datalink_tables() {
        unsafe {
            assert_eq!(crate::lookup("wpcap.dll", "pcap_version"), Some(pcap_lib_version().cast()));
            let ver = CStr::from_ptr(pcap_lib_version() as *const libc::c_char)
                .to_str()
                .unwrap();
            assert!(ver.contains("1.10"));

            assert_eq!(pcap_datalink_name_to_val(b"EN10MB\0".as_ptr()), DLT_EN10MB);
            assert_eq!(pcap_datalink_name_to_val(b"DLT_en10mb\0".as_ptr()), DLT_EN10MB);
            assert_eq!(pcap_datalink_name_to_val(b"RAW\0".as_ptr()), DLT_RAW);
            assert_eq!(pcap_datalink_name_to_val(b"NONEXISTENT\0".as_ptr()), PCAP_ERROR);

            let name = CStr::from_ptr(pcap_datalink_val_to_name(DLT_EN10MB) as *const libc::c_char)
                .to_str()
                .unwrap();
            assert_eq!(name, "EN10MB");

            let desc = CStr::from_ptr(pcap_datalink_val_to_description(DLT_EN10MB) as *const libc::c_char)
                .to_str()
                .unwrap();
            assert_eq!(desc, "Ethernet");

            assert!(pcap_datalink_val_to_name(99999).is_null());
            let fallback_desc = CStr::from_ptr(
                pcap_datalink_val_to_description_or_dlt(99999) as *const libc::c_char
            )
            .to_str()
            .unwrap();
            assert_eq!(fallback_desc, "DLT 99999");

            let st = CStr::from_ptr(pcap_statustostr(PCAP_ERROR_NO_SUCH_DEVICE) as *const libc::c_char)
                .to_str()
                .unwrap();
            assert!(st.contains("No such device"));
        }
    }

    #[test]
    fn test_findalldevs_and_lookupnet() {
        unsafe {
            let mut errbuf = [0u8; PCAP_ERRBUF_SIZE];
            let mut devs: *mut PcapIf = ptr::null_mut();
            assert_eq!(pcap_findalldevs(&mut devs, errbuf.as_mut_ptr()), 0);
            assert!(!devs.is_null());

            let mut found_lo = false;
            let mut cur = devs;
            while !cur.is_null() {
                let d = ptr::read_unaligned(cur);
                let name = CStr::from_ptr(d.name as *const libc::c_char).to_str().unwrap();
                assert!(name.starts_with(r"\Device\NPF_{"));
                if (d.flags & PCAP_IF_LOOPBACK) != 0 {
                    found_lo = true;
                    let mut net = 0u32;
                    let mut mask = 0u32;
                    assert_eq!(pcap_lookupnet(d.name, &mut net, &mut mask, errbuf.as_mut_ptr()), 0);
                }
                cur = d.next;
            }
            assert!(found_lo, "expected at least one loopback interface");
            pcap_freealldevs(devs);

            // Also test pcap_findalldevs_ex with rpcap:// source prefix
            let mut devs_ex: *mut PcapIf = ptr::null_mut();
            assert_eq!(
                pcap_findalldevs_ex(
                    b"rpcap://\0".as_ptr(),
                    ptr::null_mut(),
                    &mut devs_ex,
                    errbuf.as_mut_ptr(),
                ),
                0
            );
            assert!(!devs_ex.is_null());
            let first = ptr::read_unaligned(devs_ex);
            let name = CStr::from_ptr(first.name as *const libc::c_char).to_str().unwrap();
            assert!(name.starts_with(r"rpcap://\Device\NPF_{"));
            pcap_freealldevs(devs_ex);
        }
    }

    #[test]
    fn test_bpf_compile_validate_and_filter() {
        unsafe {
            let dead = pcap_open_dead(DLT_EN10MB, 65535);
            assert_ne!(dead, 0);
            assert_eq!(pcap_datalink(dead), DLT_EN10MB);
            assert_eq!(pcap_snapshot(dead), 65535);

            let mut prog = BpfProgram {
                bf_len: 0,
                _pad: 0,
                bf_insns: ptr::null_mut(),
            };
            assert_eq!(
                pcap_compile(dead, &mut prog, b"tcp port 443\0".as_ptr(), 1, PCAP_NETMASK_UNKNOWN),
                0
            );
            assert!(prog.bf_len > 0);
            assert!(!prog.bf_insns.is_null());
            assert_eq!(bpf_validate(prog.bf_insns, prog.bf_len as i32), 1);

            let https_pkt = make_eth_ipv4_tcp([10, 0, 0, 1], [10, 0, 0, 2], 51234, 443);
            let http_pkt = make_eth_ipv4_tcp([10, 0, 0, 1], [10, 0, 0, 2], 51234, 80);
            let dns_pkt = make_eth_ipv4_udp([10, 0, 0, 1], [10, 0, 0, 2], 51234, 443);

            let matched = bpf_filter(prog.bf_insns, https_pkt.as_ptr(), https_pkt.len() as u32, https_pkt.len() as u32);
            assert!(matched > 0, "TCP port 443 should match");

            let miss_http = bpf_filter(prog.bf_insns, http_pkt.as_ptr(), http_pkt.len() as u32, http_pkt.len() as u32);
            assert_eq!(miss_http, 0, "TCP port 80 should not match");

            let miss_udp = bpf_filter(prog.bf_insns, dns_pkt.as_ptr(), dns_pkt.len() as u32, dns_pkt.len() as u32);
            assert_eq!(miss_udp, 0, "UDP port 443 should not match tcp port 443");

            assert_eq!(pcap_setfilter(dead, &mut prog), 0);
            pcap_freecode(&mut prog);
            assert!(prog.bf_insns.is_null());

            // Also directly test fallback compiler & bpf VM ALU/scratch instructions
            let fallback_prog = compile_bpf_fallback(DLT_EN10MB, 65535, "host 10.0.0.2").unwrap();
            assert!(validate_bpf_program(&fallback_prog));
            assert!(run_bpf_program(&fallback_prog, &https_pkt, https_pkt.len() as u32) > 0);
            let other_pkt = make_eth_ipv4_tcp([192, 168, 1, 1], [192, 168, 1, 2], 1234, 443);
            assert_eq!(run_bpf_program(&fallback_prog, &other_pkt, other_pkt.len() as u32), 0);

            pcap_close(dead);
        }
    }

    #[test]
    fn test_dump_and_offline_roundtrip_with_filter() {
        unsafe {
            let tmp = std::env::temp_dir().join(format!("wpcap_rt_test_{}.pcap", std::process::id()));
            let tmp_c = CString::new(tmp.to_string_lossy().as_ref()).unwrap();

            let dead = pcap_open_dead(DLT_EN10MB, 65535);
            let dumper = pcap_dump_open(dead, tmp_c.as_ptr() as *const u8);
            assert_ne!(dumper, 0);

            let pkt1 = make_eth_ipv4_tcp([10, 1, 2, 3], [10, 1, 2, 4], 40000, 443);
            let pkt2 = make_eth_ipv4_udp([10, 1, 2, 3], [10, 1, 2, 4], 40000, 53);

            let h1 = PcapPkthdrWin32 {
                ts: PcapTimevalWin32 { tv_sec: 1700000000, tv_usec: 123456 },
                caplen: pkt1.len() as u32,
                len: pkt1.len() as u32,
            };
            let h2 = PcapPkthdrWin32 {
                ts: PcapTimevalWin32 { tv_sec: 1700000001, tv_usec: 654321 },
                caplen: pkt2.len() as u32,
                len: pkt2.len() as u32,
            };
            pcap_dump(dumper, &h1, pkt1.as_ptr());
            pcap_dump(dumper, &h2, pkt2.as_ptr());
            assert_eq!(pcap_dump_flush(dumper), 0);
            assert!(pcap_dump_ftell64(dumper) > 24);
            pcap_dump_close(dumper);
            pcap_close(dead);

            let mut errbuf = [0u8; PCAP_ERRBUF_SIZE];
            let reader = pcap_open_offline(tmp_c.as_ptr() as *const u8, errbuf.as_mut_ptr());
            assert_ne!(reader, 0);
            assert_eq!(pcap_major_version(reader), 2);
            assert_eq!(pcap_minor_version(reader), 4);
            assert_eq!(pcap_is_swapped(reader), 0);

            // Install UDP filter so only packet 2 is returned
            let mut fp = BpfProgram {
                bf_len: 0,
                _pad: 0,
                bf_insns: ptr::null_mut(),
            };
            assert_eq!(pcap_compile(reader, &mut fp, b"udp\0".as_ptr(), 1, 0), 0);
            assert_eq!(pcap_setfilter(reader, &mut fp), 0);
            pcap_freecode(&mut fp);

            let mut out_hdr: *const PcapPkthdrWin32 = ptr::null();
            let mut out_data: *const u8 = ptr::null();
            assert_eq!(pcap_next_ex(reader, &mut out_hdr, &mut out_data), 1);
            assert!(!out_hdr.is_null() && !out_data.is_null());
            let got_hdr = ptr::read_unaligned(out_hdr);
            assert_eq!(got_hdr.caplen, pkt2.len() as u32);
            assert_eq!(got_hdr.ts.tv_sec, 1700000001);

            // Next call reaches EOF (PCAP_ERROR_BREAK = -2)
            assert_eq!(pcap_next_ex(reader, &mut out_hdr, &mut out_data), PCAP_ERROR_BREAK);
            pcap_close(reader);
            let _ = std::fs::remove_file(&tmp);
        }
    }

    #[test]
    fn test_parsesrcstr_createsrcstr_and_ether_aton() {
        unsafe {
            let mut errbuf = [0u8; PCAP_ERRBUF_SIZE];
            let mut src_type = 0i32;
            let mut host = [0u8; 64];
            let mut port = [0u8; 32];
            let mut name = [0u8; 128];

            assert_eq!(
                pcap_parsesrcstr(
                    b"rpcap://\\Device\\NPF_{en0}\0".as_ptr(),
                    &mut src_type,
                    host.as_mut_ptr(),
                    port.as_mut_ptr(),
                    name.as_mut_ptr(),
                    errbuf.as_mut_ptr(),
                ),
                0
            );
            assert_eq!(src_type, PCAP_SRC_IFLOCAL);
            let parsed_name = CStr::from_ptr(name.as_ptr() as *const libc::c_char).to_str().unwrap();
            assert_eq!(parsed_name, r"\Device\NPF_{en0}");

            let mut out = [0u8; 128];
            assert_eq!(
                pcap_createsrcstr(
                    out.as_mut_ptr(),
                    PCAP_SRC_FILE,
                    ptr::null(),
                    ptr::null(),
                    b"capture.pcap\0".as_ptr(),
                    errbuf.as_mut_ptr(),
                ),
                0
            );
            let created = CStr::from_ptr(out.as_ptr() as *const libc::c_char).to_str().unwrap();
            assert_eq!(created, "file://capture.pcap");

            let mac = pcap_ether_aton(b"01:23:45:ab:cd:ef\0".as_ptr());
            assert!(!mac.is_null());
            assert_eq!(std::slice::from_raw_parts(mac, 6), &[0x01, 0x23, 0x45, 0xab, 0xcd, 0xef]);
            assert!(pcap_ether_aton(b"not-a-mac\0".as_ptr()).is_null());
        }
    }

    #[test]
    fn test_bpf_neg_min_sendqueue_overflow_and_breakloop() {
        unsafe {
            // BPF_NEG on 0x8000_0000 (i32::MIN) must wrap cleanly without panicking.
            let neg_prog = [
                insn(BPF_LD | BPF_W | BPF_IMM, 0, 0, 0x8000_0000),
                insn(BPF_ALU | BPF_NEG, 0, 0, 0),
                insn(BPF_RET | BPF_A, 0, 0, 0),
            ];
            assert!(validate_bpf_program(&neg_prog));
            assert_eq!(run_bpf_program(&neg_prog, &[0u8; 4], 4), 0x8000_0000);

            // pcap_sendqueue_queue must reject overflowing caplen cleanly without panic or OOB.
            let q = pcap_sendqueue_alloc(64);
            assert!(!q.is_null());
            let bad_hdr = PcapPkthdrWin32 {
                ts: PcapTimevalWin32 { tv_sec: 0, tv_usec: 0 },
                caplen: u32::MAX - 4,
                len: u32::MAX - 4,
            };
            let dummy = [0u8; 4];
            assert_eq!(pcap_sendqueue_queue(q, &bad_hdr, dummy.as_ptr()), -1);
            assert_eq!(ptr::read_unaligned(q).len, 0);

            // Crafted overflowing caplen inside queue buffer must terminate transmit cleanly.
            let mut crafted = ptr::read_unaligned(q);
            ptr::write_unaligned(crafted.buffer as *mut PcapPkthdrWin32, bad_hdr);
            crafted.len = std::mem::size_of::<PcapPkthdrWin32>() as u32;
            ptr::write_unaligned(q, crafted);
            let dead = pcap_open_dead(DLT_EN10MB, 65535);
            assert_eq!(pcap_sendqueue_transmit(dead, q, 0), 0);
            pcap_sendqueue_destroy(q);

            // pcap_setfilter with unaligned guest BpfInsn buffer + pcap_breakloop.
            let mut raw_bytes = [0u8; std::mem::size_of::<BpfInsn>() * 3 + 4];
            let unaligned_insns = raw_bytes.as_mut_ptr().add(1) as *mut BpfInsn;
            for (i, ins) in neg_prog.iter().enumerate() {
                ptr::write_unaligned(unaligned_insns.add(i), *ins);
            }
            let mut prog = BpfProgram {
                bf_len: neg_prog.len() as u32,
                _pad: 0,
                bf_insns: unaligned_insns,
            };
            assert_eq!(pcap_setfilter(dead, &mut prog), 0);

            pcap_breakloop(dead);
            let mut hdr_out: *const PcapPkthdrWin32 = ptr::null();
            let mut data_out: *const u8 = ptr::null();
            assert_eq!(pcap_next_ex(dead, &mut hdr_out, &mut data_out), PCAP_ERROR_BREAK);
            pcap_close(dead);
        }
    }
}
