// Ported from Wine 11.23 dlls/msv1_0/ (LGPL-2.1-or-later)

//! `msv1_0.dll`: Microsoft NTLM Authentication Package (`MSV1_0` / `NTLM`).
//!
//! Exports `SpLsaModeInitialize`, `SpUserModeInitialize`, `SpInitialize`,
//! `SpInstanceInit`, `LsaAp*`, and `Msv*` helpers, with real NTLM package info
//! and user-mode HMAC-MD5 / RC4 message signing and sealing.

use crate::misc::bcrypt::{Digest, Rc4State};
use crate::misc::cryptbase::UnicodeString;
use crate::types::{BOOL, NTSTATUS, TRUE};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_NOT_IMPLEMENTED: NTSTATUS = 0xC000_0002u32 as NTSTATUS;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as NTSTATUS;

const SEC_E_OK: NTSTATUS = 0;
const SEC_E_INVALID_HANDLE: NTSTATUS = 0x8009_0301u32 as NTSTATUS;
const SEC_E_UNSUPPORTED_FUNCTION: NTSTATUS = 0x8009_0302u32 as NTSTATUS;
const SEC_E_INVALID_TOKEN: NTSTATUS = 0x8009_0308u32 as NTSTATUS;
const SEC_E_MESSAGE_ALTERED: NTSTATUS = 0x8009_030Fu32 as NTSTATUS;
const SEC_E_BUFFER_TOO_SMALL: NTSTATUS = 0x8009_0321u32 as NTSTATUS;

const SECPKG_INTERFACE_VERSION: u32 = 0x0001_0000;
const RPC_C_AUTHN_WINNT: u16 = 10;
const NTLM_MAX_TOKEN: u32 = 2888;

const NTLM_CAPS: u32 = 0x0000_0001 // INTEGRITY
    | 0x0000_0002 // PRIVACY
    | 0x0000_0004 // TOKEN_ONLY
    | 0x0000_0010 // CONNECTION
    | 0x0000_0020 // MULTI_REQUIRED
    | 0x0000_0100 // IMPERSONATION
    | 0x0000_0200 // ACCEPT_WIN32_NAME
    | 0x0000_0800 // NEGOTIABLE
    | 0x0004_0000; // LOGON

const SECBUFFER_DATA: u32 = 1;
const SECBUFFER_TOKEN: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
struct SecPkgInfoW {
    f_capabilities: u32,
    w_version: u16,
    w_rpcid: u16,
    cb_max_token: u32,
    _pad: u32,
    name: usize,
    comment: usize,
}
const _: () = assert!(std::mem::size_of::<SecPkgInfoW>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
struct SecBuffer {
    cb_buffer: u32,
    buffer_type: u32,
    pv_buffer: *mut u8,
}
const _: () = assert!(std::mem::size_of::<SecBuffer>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
struct SecBufferDesc {
    ul_version: u32,
    c_buffers: u32,
    p_buffers: *mut SecBuffer,
}
const _: () = assert!(std::mem::size_of::<SecBufferDesc>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
struct SecPkgFunctionTable {
    slots: [usize; 38],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SecPkgUserFunctionTable {
    slots: [usize; 14],
}

struct NtlmUserCtx {
    sign_key: [u8; 16],
    send_seq: u32,
    recv_seq: u32,
    send_rc4: Rc4State,
    recv_rc4: Rc4State,
}

fn user_contexts() -> &'static Mutex<HashMap<usize, NtlmUserCtx>> {
    static MAP: OnceLock<Mutex<HashMap<usize, NtlmUserCtx>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn static_wide_z(s: &str) -> usize {
    let v: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    Box::leak(v.into_boxed_slice()).as_ptr() as usize
}

fn ntlm2_mac(sign_key: &[u8; 16], seq: u32, data: &[u8]) -> [u8; 16] {
    let mut payload = Vec::with_capacity(4 + data.len());
    payload.extend_from_slice(&seq.to_le_bytes());
    payload.extend_from_slice(data);
    let mac = Digest::Md5.hmac(sign_key, &payload);
    let mut sig = [0u8; 16];
    sig[0..4].copy_from_slice(&1u32.to_le_bytes()); // NTLMSSP_MESSAGE_SIGNATURE version 1
    sig[4..12].copy_from_slice(&mac[0..8]);
    sig[12..16].copy_from_slice(&seq.to_le_bytes());
    sig
}

unsafe fn find_buffer(desc: *mut SecBufferDesc, kind: u32) -> Option<SecBuffer> {
    if desc.is_null() {
        return None;
    }
    let d = std::ptr::read_unaligned(desc);
    if d.p_buffers.is_null() {
        return None;
    }
    for i in 0..(d.c_buffers as usize) {
        let b = std::ptr::read_unaligned(d.p_buffers.add(i));
        if (b.buffer_type & 0x0FFF_FFFF) == kind {
            return Some(b);
        }
    }
    None
}

unsafe extern "win64" fn ntlm_sp_initialize(
    _pkg_id: usize,
    _params: *mut c_void,
    _fn_table: *mut c_void,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "win64" fn ntlm_sp_shutdown() -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "win64" fn ntlm_sp_get_info(info: *mut SecPkgInfoW) -> NTSTATUS {
    if info.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    static NAME: OnceLock<usize> = OnceLock::new();
    static COMMENT: OnceLock<usize> = OnceLock::new();
    let name = *NAME.get_or_init(|| static_wide_z("NTLM"));
    let comment = *COMMENT.get_or_init(|| static_wide_z("NTLM Security Package"));
    std::ptr::write_unaligned(
        info,
        SecPkgInfoW {
            f_capabilities: NTLM_CAPS,
            w_version: 1,
            w_rpcid: RPC_C_AUTHN_WINNT,
            cb_max_token: NTLM_MAX_TOKEN,
            _pad: 0,
            name,
            comment,
        },
    );
    STATUS_SUCCESS
}

unsafe extern "win64" fn ntlm_sp_instance_init(
    _version: u32,
    _fn_table: *mut c_void,
    _user_fns: *mut *mut c_void,
) -> NTSTATUS {
    STATUS_SUCCESS
}

unsafe extern "win64" fn ntlm_sp_init_user_ctx(
    handle: usize,
    packed: *const SecBuffer,
) -> NTSTATUS {
    if handle == 0 {
        return SEC_E_INVALID_HANDLE;
    }
    let mut key = [0u8; 16];
    if !packed.is_null() {
        let sb = std::ptr::read_unaligned(packed);
        if !sb.pv_buffer.is_null() && sb.cb_buffer >= 16 {
            let off = (sb.cb_buffer as usize) - 16;
            std::ptr::copy_nonoverlapping(sb.pv_buffer.add(off), key.as_mut_ptr(), 16);
        }
    }
    let ctx = NtlmUserCtx {
        sign_key: key,
        send_seq: 0,
        recv_seq: 0,
        send_rc4: Rc4State::new(&key),
        recv_rc4: Rc4State::new(&key),
    };
    user_contexts().lock().unwrap().insert(handle, ctx);
    SEC_E_OK
}

unsafe extern "win64" fn ntlm_sp_make_signature(
    handle: usize,
    _qop: u32,
    msg: *mut SecBufferDesc,
    _seq_no: u32,
) -> NTSTATUS {
    let mut map = user_contexts().lock().unwrap();
    let Some(ctx) = map.get_mut(&handle) else {
        return SEC_E_INVALID_HANDLE;
    };
    let (Some(tok), Some(dat)) = (find_buffer(msg, SECBUFFER_TOKEN), find_buffer(msg, SECBUFFER_DATA))
    else {
        return SEC_E_INVALID_TOKEN;
    };
    if tok.cb_buffer < 16 || tok.pv_buffer.is_null() {
        return SEC_E_BUFFER_TOO_SMALL;
    }
    let slice = if dat.cb_buffer == 0 || dat.pv_buffer.is_null() {
        &[][..]
    } else {
        std::slice::from_raw_parts(dat.pv_buffer, dat.cb_buffer as usize)
    };
    let sig = ntlm2_mac(&ctx.sign_key, ctx.send_seq, slice);
    ctx.send_seq = ctx.send_seq.wrapping_add(1);
    std::ptr::copy_nonoverlapping(sig.as_ptr(), tok.pv_buffer, 16);
    SEC_E_OK
}

unsafe extern "win64" fn ntlm_sp_verify_signature(
    handle: usize,
    msg: *mut SecBufferDesc,
    _seq_no: u32,
    pf_qop: *mut u32,
) -> NTSTATUS {
    let mut map = user_contexts().lock().unwrap();
    let Some(ctx) = map.get_mut(&handle) else {
        return SEC_E_INVALID_HANDLE;
    };
    let (Some(tok), Some(dat)) = (find_buffer(msg, SECBUFFER_TOKEN), find_buffer(msg, SECBUFFER_DATA))
    else {
        return SEC_E_INVALID_TOKEN;
    };
    if tok.cb_buffer < 16 || tok.pv_buffer.is_null() {
        return SEC_E_BUFFER_TOO_SMALL;
    }
    let slice = if dat.cb_buffer == 0 || dat.pv_buffer.is_null() {
        &[][..]
    } else {
        std::slice::from_raw_parts(dat.pv_buffer, dat.cb_buffer as usize)
    };
    let expected = ntlm2_mac(&ctx.sign_key, ctx.recv_seq, slice);
    let actual = std::slice::from_raw_parts(tok.pv_buffer, 16);
    if actual != expected {
        return SEC_E_MESSAGE_ALTERED;
    }
    ctx.recv_seq = ctx.recv_seq.wrapping_add(1);
    if !pf_qop.is_null() {
        std::ptr::write_unaligned(pf_qop, 0);
    }
    SEC_E_OK
}

unsafe extern "win64" fn ntlm_sp_seal_message(
    handle: usize,
    _qop: u32,
    msg: *mut SecBufferDesc,
    _seq_no: u32,
) -> NTSTATUS {
    let mut map = user_contexts().lock().unwrap();
    let Some(ctx) = map.get_mut(&handle) else {
        return SEC_E_INVALID_HANDLE;
    };
    let (Some(tok), Some(dat)) = (find_buffer(msg, SECBUFFER_TOKEN), find_buffer(msg, SECBUFFER_DATA))
    else {
        return SEC_E_INVALID_TOKEN;
    };
    if tok.cb_buffer < 16 || tok.pv_buffer.is_null() {
        return SEC_E_BUFFER_TOO_SMALL;
    }
    let plain = if dat.cb_buffer == 0 || dat.pv_buffer.is_null() {
        &[][..]
    } else {
        std::slice::from_raw_parts(dat.pv_buffer, dat.cb_buffer as usize)
    };
    let sig = ntlm2_mac(&ctx.sign_key, ctx.send_seq, plain);
    ctx.send_seq = ctx.send_seq.wrapping_add(1);
    if !plain.is_empty() {
        let enc = ctx.send_rc4.apply(plain);
        std::ptr::copy_nonoverlapping(enc.as_ptr(), dat.pv_buffer, enc.len());
    }
    std::ptr::copy_nonoverlapping(sig.as_ptr(), tok.pv_buffer, 16);
    SEC_E_OK
}

unsafe extern "win64" fn ntlm_sp_unseal_message(
    handle: usize,
    msg: *mut SecBufferDesc,
    _seq_no: u32,
    pf_qop: *mut u32,
) -> NTSTATUS {
    let mut map = user_contexts().lock().unwrap();
    let Some(ctx) = map.get_mut(&handle) else {
        return SEC_E_INVALID_HANDLE;
    };
    let (Some(tok), Some(dat)) = (find_buffer(msg, SECBUFFER_TOKEN), find_buffer(msg, SECBUFFER_DATA))
    else {
        return SEC_E_INVALID_TOKEN;
    };
    if tok.cb_buffer < 16 || tok.pv_buffer.is_null() {
        return SEC_E_BUFFER_TOO_SMALL;
    }
    if dat.cb_buffer > 0 && !dat.pv_buffer.is_null() {
        let enc = std::slice::from_raw_parts(dat.pv_buffer, dat.cb_buffer as usize);
        let dec = ctx.recv_rc4.apply(enc);
        std::ptr::copy_nonoverlapping(dec.as_ptr(), dat.pv_buffer, dec.len());
    }
    let plain = if dat.cb_buffer == 0 || dat.pv_buffer.is_null() {
        &[][..]
    } else {
        std::slice::from_raw_parts(dat.pv_buffer, dat.cb_buffer as usize)
    };
    let expected = ntlm2_mac(&ctx.sign_key, ctx.recv_seq, plain);
    let actual = std::slice::from_raw_parts(tok.pv_buffer, 16);
    if actual != expected {
        return SEC_E_MESSAGE_ALTERED;
    }
    ctx.recv_seq = ctx.recv_seq.wrapping_add(1);
    if !pf_qop.is_null() {
        std::ptr::write_unaligned(pf_qop, 0);
    }
    SEC_E_OK
}

unsafe extern "win64" fn ntlm_sp_delete_user_ctx(handle: usize) -> NTSTATUS {
    user_contexts().lock().unwrap().remove(&handle);
    STATUS_SUCCESS
}

unsafe extern "win64" fn ntlm_sp_unsupported() -> NTSTATUS {
    SEC_E_UNSUPPORTED_FUNCTION
}

// ============================================================================
// Exported Win64 APIs (msv1_0.spec)
// ============================================================================

pub unsafe extern "win64" fn DllMain(
    _hinst: *mut c_void,
    _reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SpInitialize(
    pkg_id: usize,
    params: *mut c_void,
    fn_table: *mut c_void,
) -> NTSTATUS {
    ntlm_sp_initialize(pkg_id, params, fn_table)
}

pub unsafe extern "win64" fn SpInstanceInit(
    version: u32,
    fn_table: *mut c_void,
    user_fns: *mut *mut c_void,
) -> NTSTATUS {
    ntlm_sp_instance_init(version, fn_table, user_fns)
}

pub unsafe extern "win64" fn SpLsaModeInitialize(
    _lsa_version: u32,
    package_version: *mut u32,
    pp_tables: *mut *mut c_void,
    pc_tables: *mut u32,
) -> NTSTATUS {
    if package_version.is_null() || pp_tables.is_null() || pc_tables.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    static TABLE: OnceLock<usize> = OnceLock::new();
    let ptr = *TABLE.get_or_init(|| {
        let f_init = ntlm_sp_initialize as *const () as usize;
        let f_shut = ntlm_sp_shutdown as *const () as usize;
        let f_info = ntlm_sp_get_info as *const () as usize;
        let f_uns = ntlm_sp_unsupported as *const () as usize;
        for f in [f_init, f_shut, f_info, f_uns] {
            crate::register_native_va(f as u64, f);
        }
        let mut t = SecPkgFunctionTable { slots: [0; 38] };
        t.slots[2] = f_uns; // CallPackage
        t.slots[8] = f_init; // Initialize
        t.slots[9] = f_shut; // Shutdown
        t.slots[10] = f_info; // GetInfo
        Box::into_raw(Box::new(t)) as usize
    });
    std::ptr::write_unaligned(package_version, SECPKG_INTERFACE_VERSION);
    std::ptr::write_unaligned(pp_tables, ptr as *mut c_void);
    std::ptr::write_unaligned(pc_tables, 1);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SpUserModeInitialize(
    _lsa_version: u32,
    package_version: *mut u32,
    pp_tables: *mut *mut c_void,
    pc_tables: *mut u32,
) -> NTSTATUS {
    if package_version.is_null() || pp_tables.is_null() || pc_tables.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    static TABLE: OnceLock<usize> = OnceLock::new();
    let ptr = *TABLE.get_or_init(|| {
        let f_inst = ntlm_sp_instance_init as *const () as usize;
        let f_init = ntlm_sp_init_user_ctx as *const () as usize;
        let f_sign = ntlm_sp_make_signature as *const () as usize;
        let f_ver = ntlm_sp_verify_signature as *const () as usize;
        let f_seal = ntlm_sp_seal_message as *const () as usize;
        let f_unseal = ntlm_sp_unseal_message as *const () as usize;
        let f_del = ntlm_sp_delete_user_ctx as *const () as usize;
        for f in [f_inst, f_init, f_sign, f_ver, f_seal, f_unseal, f_del] {
            crate::register_native_va(f as u64, f);
        }
        let mut t = SecPkgUserFunctionTable { slots: [0; 14] };
        t.slots[0] = f_inst;
        t.slots[1] = f_init;
        t.slots[2] = f_sign;
        t.slots[3] = f_ver;
        t.slots[4] = f_seal;
        t.slots[5] = f_unseal;
        t.slots[9] = f_del;
        Box::into_raw(Box::new(t)) as usize
    });
    std::ptr::write_unaligned(package_version, SECPKG_INTERFACE_VERSION);
    std::ptr::write_unaligned(pp_tables, ptr as *mut c_void);
    std::ptr::write_unaligned(pc_tables, 1);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn LsaApInitializePackage(
    _package_id: u32,
    _dispatch: *mut c_void,
    _database: *mut c_void,
    _confidentiality: *mut c_void,
    _package_name: *mut *mut c_void,
) -> NTSTATUS {
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn LsaApCallPackage(
    _client_req: *mut c_void,
    _submit_buf: *mut c_void,
    _client_buf_base: *mut c_void,
    _submit_len: u32,
    _return_buf: *mut *mut c_void,
    _return_len: *mut u32,
    protocol_status: *mut NTSTATUS,
) -> NTSTATUS {
    if !protocol_status.is_null() {
        std::ptr::write_unaligned(protocol_status, STATUS_NOT_IMPLEMENTED);
    }
    STATUS_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn LsaApCallPackagePassthrough(
    client_req: *mut c_void,
    submit_buf: *mut c_void,
    client_buf_base: *mut c_void,
    submit_len: u32,
    return_buf: *mut *mut c_void,
    return_len: *mut u32,
    protocol_status: *mut NTSTATUS,
) -> NTSTATUS {
    LsaApCallPackage(
        client_req,
        submit_buf,
        client_buf_base,
        submit_len,
        return_buf,
        return_len,
        protocol_status,
    )
}

pub unsafe extern "win64" fn LsaApCallPackageUntrusted(
    client_req: *mut c_void,
    submit_buf: *mut c_void,
    client_buf_base: *mut c_void,
    submit_len: u32,
    return_buf: *mut *mut c_void,
    return_len: *mut u32,
    protocol_status: *mut NTSTATUS,
) -> NTSTATUS {
    LsaApCallPackage(
        client_req,
        submit_buf,
        client_buf_base,
        submit_len,
        return_buf,
        return_len,
        protocol_status,
    )
}

pub unsafe extern "win64" fn LsaApLogonTerminated(_logon_id: *const u64) {}

pub unsafe extern "win64" fn LsaApLogonUserEx2(
    _client_req: *mut c_void,
    _logon_type: u32,
    _auth_info: *mut c_void,
    _client_auth_base: *mut c_void,
    _auth_len: u32,
    _profile_buf: *mut *mut c_void,
    _profile_len: *mut u32,
    _logon_id: *mut u64,
    sub_status: *mut NTSTATUS,
) -> NTSTATUS {
    if !sub_status.is_null() {
        std::ptr::write_unaligned(sub_status, STATUS_NOT_IMPLEMENTED);
    }
    STATUS_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn Msv1_0ExportSubAuthenticationRoutine() -> NTSTATUS {
    STATUS_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn Msv1_0SubAuthenticationPresent(_sub_auth_id: u32) -> u8 {
    0
}

pub unsafe extern "win64" fn MsvGetLogonAttemptCount() -> u32 {
    0
}

pub unsafe extern "win64" fn MsvIsIpAddressLocal(sockaddr: *const u8) -> u8 {
    if sockaddr.is_null() {
        return 0;
    }
    let family = u16::from_le_bytes([
        std::ptr::read_unaligned(sockaddr),
        std::ptr::read_unaligned(sockaddr.add(1)),
    ]);
    match family {
        2 => {
            // AF_INET: IPv4 address at offset 4..8 (127.x.x.x is loopback)
            if std::ptr::read_unaligned(sockaddr.add(4)) == 127 { 1 } else { 0 }
        }
        23 => {
            // AF_INET6: 16-byte address at offset 8..24 (::1 is loopback)
            let mut addr = [0u8; 16];
            std::ptr::copy_nonoverlapping(sockaddr.add(8), addr.as_mut_ptr(), 16);
            if addr[..15].iter().all(|&b| b == 0) && addr[15] == 1 { 1 } else { 0 }
        }
        _ => 0,
    }
}

pub unsafe extern "win64" fn MsvIsLocalhostAliases(name: *const UnicodeString) -> u8 {
    if name.is_null() {
        return 0;
    }
    let us = std::ptr::read_unaligned(name);
    if us.length == 0 || us.buffer.is_null() {
        return 0;
    }
    let n = (us.length / 2) as usize;
    let mut w = Vec::with_capacity(n);
    for i in 0..n {
        w.push(std::ptr::read_unaligned(us.buffer.add(i)));
    }
    let s = String::from_utf16_lossy(&w).to_ascii_lowercase();
    if matches!(s.as_str(), "localhost" | "127.0.0.1" | "::1") { 1 } else { 0 }
}

pub unsafe extern "win64" fn MsvSamLogoff(_logon_id: *const u64) -> NTSTATUS {
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn MsvSamValidate() -> NTSTATUS {
    STATUS_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn MsvValidateTarget(target: *const c_void) -> NTSTATUS {
    if target.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ntlm_tables_seal_unseal_and_localhost_checks() {
        unsafe {
            let mut ver = 0u32;
            let mut tbl: *mut c_void = std::ptr::null_mut();
            let mut cnt = 0u32;
            assert_eq!(SpLsaModeInitialize(SECPKG_INTERFACE_VERSION, &mut ver, &mut tbl, &mut cnt), STATUS_SUCCESS);
            assert_eq!(cnt, 1);

            let lsa = std::ptr::read_unaligned(tbl as *const SecPkgFunctionTable);
            let get_info: unsafe extern "win64" fn(*mut SecPkgInfoW) -> NTSTATUS =
                std::mem::transmute(lsa.slots[10]);
            let mut info = std::mem::zeroed::<SecPkgInfoW>();
            assert_eq!(get_info(&mut info), STATUS_SUCCESS);
            assert_eq!(info.w_rpcid, RPC_C_AUTHN_WINNT);
            assert_eq!(crate::strings::from_wide(info.name as *const u16), "NTLM");

            // User-mode seal/unseal roundtrip
            let mut utbl: *mut c_void = std::ptr::null_mut();
            let mut ucnt = 0u32;
            assert_eq!(SpUserModeInitialize(SECPKG_INTERFACE_VERSION, &mut ver, &mut utbl, &mut ucnt), STATUS_SUCCESS);
            let ut = std::ptr::read_unaligned(utbl as *const SecPkgUserFunctionTable);
            let init_ctx: unsafe extern "win64" fn(usize, *const SecBuffer) -> NTSTATUS =
                std::mem::transmute(ut.slots[1]);
            let seal: unsafe extern "win64" fn(usize, u32, *mut SecBufferDesc, u32) -> NTSTATUS =
                std::mem::transmute(ut.slots[4]);
            let unseal: unsafe extern "win64" fn(usize, *mut SecBufferDesc, u32, *mut u32) -> NTSTATUS =
                std::mem::transmute(ut.slots[5]);
            let del_ctx: unsafe extern "win64" fn(usize) -> NTSTATUS =
                std::mem::transmute(ut.slots[9]);

            let mut session_key = *b"0123456789ABCDEF";
            let packed = SecBuffer { cb_buffer: 16, buffer_type: SECBUFFER_TOKEN, pv_buffer: session_key.as_mut_ptr() };
            let h = 0x55AAusize;
            assert_eq!(init_ctx(h, &packed), SEC_E_OK);

            let mut sig = [0u8; 16];
            let mut payload = *b"Hello NTLM seal!";
            let mut bufs = [
                SecBuffer { cb_buffer: 16, buffer_type: SECBUFFER_TOKEN, pv_buffer: sig.as_mut_ptr() },
                SecBuffer { cb_buffer: payload.len() as u32, buffer_type: SECBUFFER_DATA, pv_buffer: payload.as_mut_ptr() },
            ];
            let mut desc = SecBufferDesc { ul_version: 0, c_buffers: 2, p_buffers: bufs.as_mut_ptr() };
            assert_eq!(seal(h, 0, &mut desc, 0), SEC_E_OK);
            assert_ne!(&payload, b"Hello NTLM seal!");

            let mut qop = 99u32;
            assert_eq!(unseal(h, &mut desc, 0, &mut qop), SEC_E_OK);
            assert_eq!(qop, 0);
            assert_eq!(&payload, b"Hello NTLM seal!");
            assert_eq!(del_ctx(h), STATUS_SUCCESS);

            // Localhost / IP checks
            let mut sin = [0u8; 16];
            sin[0..2].copy_from_slice(&2u16.to_le_bytes()); // AF_INET
            sin[4..8].copy_from_slice(&[127, 0, 0, 1]);
            assert_eq!(MsvIsIpAddressLocal(sin.as_ptr()), 1);
            sin[4] = 8;
            assert_eq!(MsvIsIpAddressLocal(sin.as_ptr()), 0);

            let w: Vec<u16> = "LOCALHOST".encode_utf16().collect();
            let us = UnicodeString {
                length: (w.len() * 2) as u16,
                maximum_length: (w.len() * 2) as u16,
                _pad: 0,
                buffer: w.as_ptr(),
            };
            assert_eq!(MsvIsLocalhostAliases(&us), 1);
        }
    }
}
