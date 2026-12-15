//! Local Extended MAPI `IMAPISession` bridge for `ScMAPIXFromSMAPI` and
//! `ScMAPIXFromCMC`.
//!
//! ABI and method tables from MinGW-w64 public-domain `mapi.h`
//! (`ScMAPIXFromSMAPI`), `xcmcmsx2.h` (`ScMAPIXFromCMC`), `mapix.h`
//! (`IMAPISession`), and `mapiguid.h` (`IID_IMAPISession`, `IID_IProfSect`),
//! plus Microsoft Learn `ScMAPIXFromSMAPI` and `IMAPISession`.
//!
//! Bridges an active guest-local Simple MAPI (`MAPILogon`) or CMC (`cmc_logon`)
//! session handle into a local `IMAPISession` COM object supporting store and
//! status tables, binary EntryID comparison, address-type enumeration,
//! identity query, per-session profile sections (`IPropData`), advise sink
//! registration, and logoff. External mail stores, address books, transports,
//! and interactive forms remain unsupported and return documented MAPI errors.

use super::values::{self as v, out};
use super::*;
use crate::com::ComPtr;
use std::collections::HashMap;

const IID_IMAPISESSION: Guid = guid("00020300-0000-0000-c000-000000000046");
const IID_IPROFSECT: Guid = guid("00020304-0000-0000-c000-000000000046");

const MAPI_E_UNKNOWN_FLAGS: SCODE = 0x8004_0106u32 as i32;
const MAPI_E_INVALID_OBJECT: SCODE = 0x8004_0108u32 as i32;

const MAPI_STORE: ULONG = 0x0000_0001;
const MAPI_STATUS: ULONG = 0x0000_000A;
const MAPI_SUBSYSTEM: ULONG = 39;
const STATUS_AVAILABLE: ULONG = 0x0000_0001;
const STATUS_DEFAULT_STORE: ULONG = 0x0000_0002;

const PR_ENTRYID: ULONG = (0x0FFF << 16) | PT_BINARY;
const PR_RECORD_KEY: ULONG = (0x0FF9 << 16) | PT_BINARY;
const PR_OBJECT_TYPE: ULONG = (0x0FFE << 16) | PT_LONG;
const PR_ROWID: ULONG = (0x3000 << 16) | PT_LONG;
const PR_DISPLAY_NAME_A: ULONG = (0x3001 << 16) | PT_STRING8;
const PR_DISPLAY_NAME_W: ULONG = (0x3001 << 16) | PT_UNICODE;
const PR_PROVIDER_DISPLAY_A: ULONG = (0x3006 << 16) | PT_STRING8;
const PR_PROVIDER_DISPLAY_W: ULONG = (0x3006 << 16) | PT_UNICODE;
const PR_RESOURCE_FLAGS: ULONG = (0x3009 << 16) | PT_LONG;
const PR_DEFAULT_STORE: ULONG = (0x3400 << 16) | PT_BOOLEAN;
const PR_RESOURCE_TYPE: ULONG = (0x3E03 << 16) | PT_LONG;
const PR_STATUS_CODE: ULONG = (0x3E04 << 16) | PT_LONG;

// Deterministic local provider MAPIUID for session/store EntryIDs.
const LOCAL_SESSION_MUID: [u8; 16] = [
    0x50, 0x4F, 0x52, 0x54, 0x4D, 0x41, 0x50, 0x49, 0x53, 0x45, 0x53, 0x53, 0x00, 0x01, 0x00,
    0x01,
];

struct SessionState {
    logged_off: bool,
    next_conn: ULONG,
    advises: HashMap<ULONG, ComPtr>,
    profile_sections: HashMap<[u8; 16], LPVOID>,
}

struct SessionInner {
    session_id: LHANDLE,
    state: Mutex<SessionState>,
}

impl Drop for SessionInner {
    fn drop(&mut self) {
        let (advises, sections) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                std::mem::take(&mut st.advises),
                std::mem::take(&mut st.profile_sections),
            )
        };
        drop(advises);
        for (_, obj) in sections {
            unsafe {
                com_call_release(obj);
            }
        }
        MAPI_OBJECT_COUNT.fetch_sub(1, Ordering::Relaxed);
    }
}

type This = *mut ComObj<SessionInner>;

pub(super) fn make_local_entry_id(kind: u32, session_id: LHANDLE) -> [u8; 28] {
    let mut out = [0u8; 28];
    // 4-byte flags (0), 16-byte MAPIUID, 4-byte kind, 4-byte session tag.
    out[4..20].copy_from_slice(&LOCAL_SESSION_MUID);
    out[20..24].copy_from_slice(&kind.to_le_bytes());
    out[24..28].copy_from_slice(&(session_id as u32).to_le_bytes());
    out
}

fn prop_long(tag: ULONG, val: ULONG) -> SPropValue {
    let mut p = SPropValue {
        ulPropTag: tag,
        dwAlignPad: 0,
        value: [0u8; 16],
    };
    p.value[0..4].copy_from_slice(&val.to_le_bytes());
    p
}

fn prop_bool(tag: ULONG, val: bool) -> SPropValue {
    let mut p = SPropValue {
        ulPropTag: tag,
        dwAlignPad: 0,
        value: [0u8; 16],
    };
    let v: u16 = if val { 1 } else { 0 };
    p.value[0..2].copy_from_slice(&v.to_le_bytes());
    p
}

fn prop_bin(tag: ULONG, bytes: &mut [u8]) -> SPropValue {
    let mut p = SPropValue {
        ulPropTag: tag,
        dwAlignPad: 0,
        value: [0u8; 16],
    };
    p.set_bin(bytes.len() as ULONG, bytes.as_mut_ptr());
    p
}

fn prop_ansi(tag: ULONG, nul_terminated: &mut [u8]) -> SPropValue {
    let mut p = SPropValue {
        ulPropTag: tag,
        dwAlignPad: 0,
        value: [0u8; 16],
    };
    p.set_ptr0(nul_terminated.as_mut_ptr().cast());
    p
}

fn prop_wide(tag: ULONG, nul_terminated: &mut [u16]) -> SPropValue {
    let mut p = SPropValue {
        ulPropTag: tag,
        dwAlignPad: 0,
        value: [0u8; 16],
    };
    p.set_ptr0(nul_terminated.as_mut_ptr().cast());
    p
}

unsafe fn build_single_row_table(columns: &[ULONG], row_props: &mut [SPropValue]) -> Result<LPVOID, HRESULT> {
    let mut tag_buf = Vec::with_capacity(1 + columns.len());
    tag_buf.push(columns.len() as ULONG);
    tag_buf.extend_from_slice(columns);

    let mut tbl_data: LPVOID = ptr::null_mut();
    let sc = CreateTable(
        ptr::null(),
        MAPIAllocateBuffer as *const () as LPVOID,
        MAPIAllocateMore as *const () as LPVOID,
        MAPIFreeBuffer as *const () as LPVOID,
        ptr::null_mut(),
        1, // TBLTYPE_KEYSET
        PR_ROWID,
        tag_buf.as_ptr().cast::<SPropTagArray>(),
        &mut tbl_data,
    );
    if sc < 0 || tbl_data.is_null() {
        return Err(if sc < 0 { sc } else { E_OUTOFMEMORY });
    }

    let row = SRow {
        ulAdrEntryPad: 0,
        cValues: row_props.len() as ULONG,
        lpProps: row_props.as_mut_ptr(),
    };
    // ITableData::HrModifyRow is vtable slot 4.
    if let Err(hr) = v::call(tbl_data, 4, &[ptr::addr_of!(row) as u64]) {
        com_call_release(tbl_data);
        return Err(hr);
    }

    let mut view: LPVOID = ptr::null_mut();
    // ITableData::HrGetView is vtable slot 3.
    if let Err(hr) = v::call(tbl_data, 3, &[0, 0, 0, ptr::addr_of_mut!(view) as u64]) {
        com_call_release(tbl_data);
        return Err(hr);
    }
    com_call_release(tbl_data);
    Ok(view)
}

unsafe fn check_active(this: This) -> Result<LHANDLE, HRESULT> {
    if this.is_null() {
        return Err(MAPI_E_INVALID_PARAMETER);
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.logged_off {
        return Err(MAPI_E_INVALID_OBJECT);
    }
    Ok((*this).inner.session_id)
}

// ---------------------------------------------------------------------------
// IMAPISession COM methods (mapix.h, 22 slots)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn sess_query_interface(
    this: This,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !out(ppv) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() || !mailbox::readable(riid) {
        return E_INVALIDARG;
    }
    let id = ptr::read_unaligned(riid);
    if id == IID_IUnknown || id == IID_IMAPISESSION {
        ComObj::add_ref(this);
        ptr::write_unaligned(ppv, this.cast());
        return S_OK;
    }
    MAPI_E_INTERFACE_NOT_SUPPORTED
}

unsafe extern "win64" fn sess_add_ref(this: This) -> ULONG {
    ComObj::add_ref(this)
}

unsafe extern "win64" fn sess_release(this: This) -> ULONG {
    ComObj::release(this)
}

unsafe extern "win64" fn sess_get_last_error(
    this: This,
    _h_result: HRESULT,
    ul_flags: ULONG,
    lpp_error: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || !out(lpp_error) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_error);
    if (ul_flags & !MAPI_UNICODE) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    S_OK
}

unsafe extern "win64" fn sess_get_msg_stores_table(
    this: This,
    ul_flags: ULONG,
    lpp_table: *mut LPVOID,
) -> HRESULT {
    if !out(lpp_table) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_table);
    if (ul_flags & !MAPI_UNICODE) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    let session_id = match check_active(this) {
        Ok(id) => id,
        Err(hr) => return hr,
    };
    let unicode = (ul_flags & MAPI_UNICODE) != 0;
    let mut eid = make_local_entry_id(1, session_id);
    let mut rkey = make_local_entry_id(2, session_id);
    let mut disp_a = b"Local Draft Store\0".to_vec();
    let mut prov_a = b"Local Simple MAPI\0".to_vec();
    let mut disp_w = strings::to_wide_z("Local Draft Store");
    let mut prov_w = strings::to_wide_z("Local Simple MAPI");

    let disp_tag = if unicode { PR_DISPLAY_NAME_W } else { PR_DISPLAY_NAME_A };
    let prov_tag = if unicode { PR_PROVIDER_DISPLAY_W } else { PR_PROVIDER_DISPLAY_A };
    let cols = [
        PR_ROWID,
        PR_ENTRYID,
        PR_RECORD_KEY,
        PR_OBJECT_TYPE,
        disp_tag,
        prov_tag,
        PR_DEFAULT_STORE,
        PR_RESOURCE_FLAGS,
    ];
    let mut props = [
        prop_long(PR_ROWID, 1),
        prop_bin(PR_ENTRYID, &mut eid),
        prop_bin(PR_RECORD_KEY, &mut rkey),
        prop_long(PR_OBJECT_TYPE, MAPI_STORE),
        if unicode {
            prop_wide(PR_DISPLAY_NAME_W, &mut disp_w)
        } else {
            prop_ansi(PR_DISPLAY_NAME_A, &mut disp_a)
        },
        if unicode {
            prop_wide(PR_PROVIDER_DISPLAY_W, &mut prov_w)
        } else {
            prop_ansi(PR_PROVIDER_DISPLAY_A, &mut prov_a)
        },
        prop_bool(PR_DEFAULT_STORE, true),
        prop_long(PR_RESOURCE_FLAGS, STATUS_DEFAULT_STORE),
    ];
    match build_single_row_table(&cols, &mut props) {
        Ok(view) => {
            ptr::write_unaligned(lpp_table, view);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sess_open_msg_store(
    _this: This,
    _ui_param: ULONG_PTR,
    _cb_eid: ULONG,
    _lp_eid: *const u8,
    _lp_iface: *const Guid,
    _ul_flags: ULONG,
    lpp_mdb: *mut LPVOID,
) -> HRESULT {
    if !out(lpp_mdb) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_mdb);
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn sess_open_address_book(
    _this: This,
    _ui_param: ULONG_PTR,
    _lp_iface: *const Guid,
    _ul_flags: ULONG,
    lpp_adr_book: *mut LPVOID,
) -> HRESULT {
    if !out(lpp_adr_book) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_adr_book);
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn sess_open_profile_section(
    this: This,
    lp_uid: *const u8,
    lp_iface: *const Guid,
    _ul_flags: ULONG,
    lpp_prof_sect: *mut LPVOID,
) -> HRESULT {
    if !out(lpp_prof_sect) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_prof_sect);
    if let Err(hr) = check_active(this) {
        return hr;
    }
    if lp_uid.is_null() || !validation::readable(lp_uid as usize, 16) {
        return MAPI_E_INVALID_PARAMETER;
    }
    if !lp_iface.is_null() {
        if !mailbox::readable(lp_iface) {
            return MAPI_E_INVALID_PARAMETER;
        }
        let iid = ptr::read_unaligned(lp_iface);
        if iid != IID_IUnknown && iid != IID_IMAPIProp && iid != IID_IPROFSECT && iid != IID_IMAPIPropData {
            return MAPI_E_INTERFACE_NOT_SUPPORTED;
        }
    }
    let key = ptr::read_unaligned(lp_uid.cast::<[u8; 16]>());
    let existing = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.profile_sections.get(&key).copied()
    };
    if let Some(obj) = existing {
        com_call_add_ref(obj);
        ptr::write_unaligned(lpp_prof_sect, obj);
        return S_OK;
    }
    // Create outside lock, then insert (resolving any concurrent race cleanly).
    let mut created: LPVOID = ptr::null_mut();
    let sc = CreateIProp(
        &IID_IMAPIPropData,
        MAPIAllocateBuffer as *const () as LPVOID,
        MAPIAllocateMore as *const () as LPVOID,
        MAPIFreeBuffer as *const () as LPVOID,
        ptr::null_mut(),
        &mut created,
    );
    if sc < 0 || created.is_null() {
        return if sc < 0 { sc } else { E_OUTOFMEMORY };
    }
    let winner = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.logged_off {
            None
        } else if let Some(&prev) = st.profile_sections.get(&key) {
            Some((prev, true))
        } else {
            st.profile_sections.insert(key, created);
            Some((created, false))
        }
    };
    match winner {
        None => {
            com_call_release(created);
            MAPI_E_INVALID_OBJECT
        }
        Some((prev, raced)) => {
            if raced {
                com_call_release(created);
            }
            com_call_add_ref(prev);
            ptr::write_unaligned(lpp_prof_sect, prev);
            S_OK
        }
    }
}

unsafe extern "win64" fn sess_get_status_table(
    this: This,
    ul_flags: ULONG,
    lpp_table: *mut LPVOID,
) -> HRESULT {
    if !out(lpp_table) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_table);
    if (ul_flags & !MAPI_UNICODE) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    let session_id = match check_active(this) {
        Ok(id) => id,
        Err(hr) => return hr,
    };
    let unicode = (ul_flags & MAPI_UNICODE) != 0;
    let mut eid = make_local_entry_id(3, session_id);
    let mut disp_a = b"MAPI Subsystem\0".to_vec();
    let mut disp_w = strings::to_wide_z("MAPI Subsystem");
    let disp_tag = if unicode { PR_DISPLAY_NAME_W } else { PR_DISPLAY_NAME_A };
    let cols = [
        PR_ROWID,
        PR_ENTRYID,
        PR_OBJECT_TYPE,
        disp_tag,
        PR_RESOURCE_TYPE,
        PR_STATUS_CODE,
    ];
    let mut props = [
        prop_long(PR_ROWID, 1),
        prop_bin(PR_ENTRYID, &mut eid),
        prop_long(PR_OBJECT_TYPE, MAPI_STATUS),
        if unicode {
            prop_wide(PR_DISPLAY_NAME_W, &mut disp_w)
        } else {
            prop_ansi(PR_DISPLAY_NAME_A, &mut disp_a)
        },
        prop_long(PR_RESOURCE_TYPE, MAPI_SUBSYSTEM),
        prop_long(PR_STATUS_CODE, STATUS_AVAILABLE),
    ];
    match build_single_row_table(&cols, &mut props) {
        Ok(view) => {
            ptr::write_unaligned(lpp_table, view);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sess_open_entry(
    this: This,
    _cb_eid: ULONG,
    _lp_eid: *const u8,
    _lp_iface: *const Guid,
    _ul_flags: ULONG,
    lpul_obj_type: *mut ULONG,
    lpp_unk: *mut LPVOID,
) -> HRESULT {
    if !out(lpp_unk) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_unk);
    if !lpul_obj_type.is_null() {
        if !out(lpul_obj_type) {
            return MAPI_E_INVALID_PARAMETER;
        }
        ptr::write_unaligned(lpul_obj_type, 0);
    }
    if let Err(hr) = check_active(this) {
        return hr;
    }
    MAPI_E_NOT_FOUND
}

unsafe extern "win64" fn sess_compare_entry_ids(
    this: This,
    cb1: ULONG,
    lp1: *const u8,
    cb2: ULONG,
    lp2: *const u8,
    ul_flags: ULONG,
    lpul_result: *mut ULONG,
) -> HRESULT {
    if !out(lpul_result) {
        return MAPI_E_INVALID_PARAMETER;
    }
    ptr::write_unaligned(lpul_result, FALSE as ULONG);
    if let Err(hr) = check_active(this) {
        return hr;
    }
    if ul_flags != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    if (cb1 > 0 && (lp1.is_null() || !validation::readable(lp1 as usize, cb1 as usize)))
        || (cb2 > 0 && (lp2.is_null() || !validation::readable(lp2 as usize, cb2 as usize)))
    {
        return MAPI_E_INVALID_PARAMETER;
    }
    let equal = cb1 == cb2 && {
        let mut same = true;
        for i in 0..(cb1 as usize) {
            if ptr::read_unaligned(lp1.add(i)) != ptr::read_unaligned(lp2.add(i)) {
                same = false;
                break;
            }
        }
        same
    };
    ptr::write_unaligned(lpul_result, if equal { TRUE as ULONG } else { FALSE as ULONG });
    S_OK
}

unsafe extern "win64" fn sess_advise(
    this: This,
    cb_eid: ULONG,
    lp_eid: *const u8,
    _event_mask: ULONG,
    lp_sink: LPVOID,
    lpul_conn: *mut ULONG,
) -> HRESULT {
    if !out(lpul_conn) {
        return MAPI_E_INVALID_PARAMETER;
    }
    ptr::write_unaligned(lpul_conn, 0);
    if let Err(hr) = check_active(this) {
        return hr;
    }
    if cb_eid > 0 && (lp_eid.is_null() || !validation::readable(lp_eid as usize, cb_eid as usize)) {
        return MAPI_E_INVALID_PARAMETER;
    }
    let retained = match v::retain(lp_sink) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.logged_off {
        drop(st);
        drop(retained);
        return MAPI_E_INVALID_OBJECT;
    }
    let conn = st.next_conn.max(1);
    st.next_conn = conn.wrapping_add(1).max(1);
    st.advises.insert(conn, retained);
    ptr::write_unaligned(lpul_conn, conn);
    S_OK
}

unsafe extern "win64" fn sess_unadvise(this: This, ul_conn: ULONG) -> HRESULT {
    if this.is_null() || ul_conn == 0 {
        return MAPI_E_INVALID_PARAMETER;
    }
    let removed = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.advises.remove(&ul_conn)
    };
    match removed {
        Some(sink) => {
            drop(sink);
            S_OK
        }
        None => MAPI_E_NOT_FOUND,
    }
}

unsafe extern "win64" fn sess_message_options(
    _this: This,
    _ui_param: ULONG_PTR,
    _ul_flags: ULONG,
    _adr_type: LPVOID,
    _lp_msg: LPVOID,
) -> HRESULT {
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn sess_query_default_message_opt(
    _this: This,
    _adr_type: LPVOID,
    _ul_flags: ULONG,
    lpc_values: *mut ULONG,
    lpp_options: *mut LPVOID,
) -> HRESULT {
    if !lpc_values.is_null() && out(lpc_values) {
        ptr::write_unaligned(lpc_values, 0);
    }
    if !lpp_options.is_null() && out(lpp_options) {
        write_null_out(lpp_options);
    }
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn sess_enum_adr_types(
    this: This,
    ul_flags: ULONG,
    lpc_adr_types: *mut ULONG,
    lpppsz_adr_types: *mut *mut LPVOID,
) -> HRESULT {
    if !out(lpc_adr_types) || !out(lpppsz_adr_types) {
        return MAPI_E_INVALID_PARAMETER;
    }
    ptr::write_unaligned(lpc_adr_types, 0);
    write_null_out(lpppsz_adr_types);
    if let Err(hr) = check_active(this) {
        return hr;
    }
    if (ul_flags & !MAPI_UNICODE) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    let Some(arr) = mailbox::Buffer::new::<LPVOID>(1) else {
        return E_OUTOFMEMORY;
    };
    let entry: LPVOID = if (ul_flags & MAPI_UNICODE) != 0 {
        let wide = strings::to_wide_z("SMTP");
        let Some(p) = arr.more::<u16>(wide.len()) else {
            return E_OUTOFMEMORY;
        };
        copy_bytes(wide.as_ptr().cast(), p.cast(), wide.len() * 2);
        p.cast()
    } else {
        let Some(p) = arr.text(b"SMTP") else {
            return E_OUTOFMEMORY;
        };
        p.cast()
    };
    ptr::write_unaligned(arr.0.cast::<LPVOID>(), entry);
    ptr::write_unaligned(lpc_adr_types, 1);
    arr.publish(lpppsz_adr_types);
    S_OK
}

unsafe extern "win64" fn sess_query_identity(
    this: This,
    lpcb_eid: *mut ULONG,
    lpp_eid: *mut *mut u8,
) -> HRESULT {
    if !out(lpcb_eid) || !out(lpp_eid) {
        return MAPI_E_INVALID_PARAMETER;
    }
    ptr::write_unaligned(lpcb_eid, 0);
    write_null_out(lpp_eid);
    let session_id = match check_active(this) {
        Ok(id) => id,
        Err(hr) => return hr,
    };
    let eid = make_local_entry_id(4, session_id);
    let Some(buf) = mailbox::Buffer::new::<u8>(eid.len()) else {
        return E_OUTOFMEMORY;
    };
    copy_bytes(eid.as_ptr(), buf.0.cast(), eid.len());
    ptr::write_unaligned(lpcb_eid, eid.len() as ULONG);
    buf.publish(lpp_eid);
    S_OK
}

unsafe extern "win64" fn sess_logoff(
    this: This,
    _ui_param: ULONG_PTR,
    _ul_flags: ULONG,
    ul_reserved: ULONG,
) -> HRESULT {
    if this.is_null() || ul_reserved != 0 {
        return MAPI_E_INVALID_PARAMETER;
    }
    let (advises, sections) = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.logged_off = true;
        (
            std::mem::take(&mut st.advises),
            std::mem::take(&mut st.profile_sections),
        )
    };
    drop(advises);
    for (_, obj) in sections {
        com_call_release(obj);
    }
    S_OK
}

unsafe extern "win64" fn sess_set_default_store(
    _this: This,
    _ul_flags: ULONG,
    _cb_eid: ULONG,
    _lp_eid: *const u8,
) -> HRESULT {
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn sess_admin_services(
    _this: This,
    _ul_flags: ULONG,
    lpp_admin: *mut LPVOID,
) -> HRESULT {
    if !out(lpp_admin) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_admin);
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn sess_show_form(
    _this: This,
    _ui_param: ULONG_PTR,
    _lp_store: LPVOID,
    _lp_folder: LPVOID,
    _lp_iface: *const Guid,
    _msg_token: ULONG,
    _lp_msg_sent: LPVOID,
    _ul_flags: ULONG,
    _msg_status: usize,
    _msg_flags: usize,
    _access: usize,
    _msg_class: LPSTR,
) -> HRESULT {
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn sess_prepare_form(
    _this: This,
    _lp_iface: *const Guid,
    _lp_msg: LPVOID,
    lpul_token: *mut ULONG,
) -> HRESULT {
    if !lpul_token.is_null() && out(lpul_token) {
        ptr::write_unaligned(lpul_token, 0);
    }
    MAPI_E_NO_SUPPORT
}

fn session_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 22]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sess_query_interface as *const () as usize,
            sess_add_ref as *const () as usize,
            sess_release as *const () as usize,
            sess_get_last_error as *const () as usize,
            sess_get_msg_stores_table as *const () as usize,
            sess_open_msg_store as *const () as usize,
            sess_open_address_book as *const () as usize,
            sess_open_profile_section as *const () as usize,
            sess_get_status_table as *const () as usize,
            sess_open_entry as *const () as usize,
            sess_compare_entry_ids as *const () as usize,
            sess_advise as *const () as usize,
            sess_unadvise as *const () as usize,
            sess_message_options as *const () as usize,
            sess_query_default_message_opt as *const () as usize,
            sess_enum_adr_types as *const () as usize,
            sess_query_identity as *const () as usize,
            sess_logoff as *const () as usize,
            sess_set_default_store as *const () as usize,
            sess_admin_services as *const () as usize,
            sess_show_form as *const () as usize,
            sess_prepare_form as *const () as usize,
        ]
    })
}

unsafe fn bridge_session(
    session_id: LHANDLE,
    ul_flags: ULONG,
    lp_interface: *const Guid,
    lpp_mapi_session: *mut LPVOID,
) -> SCODE {
    if !out(lpp_mapi_session) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_mapi_session);
    if ul_flags != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    if !lp_interface.is_null() {
        if !mailbox::readable(lp_interface) {
            return MAPI_E_INVALID_PARAMETER;
        }
        let iid = ptr::read_unaligned(lp_interface);
        if iid != IID_IUnknown && iid != IID_IMAPISESSION {
            return MAPI_E_INTERFACE_NOT_SUPPORTED;
        }
    }
    if session_id == 0 {
        return MAPI_E_INVALID_PARAMETER;
    }
    let active = simple_mapi_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sessions
        .contains_key(&session_id);
    if !active {
        return MAPI_E_LOGON_FAILED;
    }

    MAPI_OBJECT_COUNT.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(
        session_vtbl(),
        SessionInner {
            session_id,
            state: Mutex::new(SessionState {
                logged_off: false,
                next_conn: 1,
                advises: HashMap::new(),
                profile_sections: HashMap::new(),
            }),
        },
    );
    ptr::write_unaligned(lpp_mapi_session, obj.cast());
    S_OK
}

/// MinGW-w64 `mapi.h` & Microsoft Learn: converts a Simple MAPI `LHANDLE`
/// session into a guest-local Extended MAPI `IMAPISession`.
pub(crate) unsafe extern "win64" fn ScMAPIXFromSMAPI(
    lh_simple_session: LHANDLE,
    ul_flags: ULONG,
    lp_interface: *const Guid,
    lpp_mapi_session: *mut LPVOID,
) -> SCODE {
    bridge_session(lh_simple_session, ul_flags, lp_interface, lpp_mapi_session)
}

/// MinGW-w64 `xcmcmsx2.h`: converts a CMC `CMC_session_id` session into a
/// guest-local Extended MAPI `IMAPISession`.
pub(crate) unsafe extern "win64" fn ScMAPIXFromCMC(
    cmc_session: u32,
    ul_flags: ULONG,
    lp_interface: *const Guid,
    lpp_mapi_session: *mut LPVOID,
) -> SCODE {
    bridge_session(cmc_session as LHANDLE, ul_flags, lp_interface, lpp_mapi_session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smapi_and_cmc_bridge_to_working_mapi_session() {
        unsafe {
            // Invalid arguments & inactive sessions rejected cleanly.
            let mut out_sess: LPVOID = 1usize as LPVOID;
            assert_eq!(
                ScMAPIXFromSMAPI(0, 0, ptr::null(), &mut out_sess),
                MAPI_E_INVALID_PARAMETER
            );
            assert!(out_sess.is_null());
            assert_eq!(
                ScMAPIXFromSMAPI(999_999, 0, ptr::null(), &mut out_sess),
                MAPI_E_LOGON_FAILED
            );
            assert_eq!(
                ScMAPIXFromCMC(0, 0, ptr::null(), &mut out_sess),
                MAPI_E_INVALID_PARAMETER
            );

            // Simple MAPI logon -> ScMAPIXFromSMAPI.
            let mut lh: LHANDLE = 0;
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut lh),
                SUCCESS_SUCCESS
            );
            assert_eq!(
                ScMAPIXFromSMAPI(lh, 1, ptr::null(), &mut out_sess),
                MAPI_E_UNKNOWN_FLAGS
            );
            let wrong_iid = guid("11111111-2222-3333-4444-555555555555");
            assert_eq!(
                ScMAPIXFromSMAPI(lh, 0, &wrong_iid, &mut out_sess),
                MAPI_E_INTERFACE_NOT_SUPPORTED
            );
            assert_eq!(
                ScMAPIXFromSMAPI(lh, 0, &IID_IMAPISESSION, &mut out_sess),
                S_OK
            );
            assert!(!out_sess.is_null());

            // QueryInterface -> IID_IMAPISession
            let mut qi: LPVOID = ptr::null_mut();
            assert_eq!(
                v::call(
                    out_sess,
                    0,
                    &[
                        &IID_IMAPISESSION as *const _ as u64,
                        ptr::addr_of_mut!(qi) as u64,
                    ],
                ),
                Ok(S_OK)
            );
            assert_eq!(qi, out_sess);
            assert_eq!(UlRelease(qi), 1);

            // GetMsgStoresTable (slot 4) & GetStatusTable (slot 8)
            for slot in [4usize, 8usize] {
                let mut tbl: LPVOID = ptr::null_mut();
                assert_eq!(v::call(out_sess, slot, &[0, ptr::addr_of_mut!(tbl) as u64]), Ok(S_OK));
                assert!(!tbl.is_null());
                let mut rows: *mut SRowSet = ptr::null_mut();
                assert_eq!(
                    HrQueryAllRows(tbl, ptr::null(), ptr::null_mut(), ptr::null_mut(), 0, &mut rows),
                    S_OK
                );
                assert!(!rows.is_null());
                assert_eq!(ptr::read_unaligned(rows as *const ULONG), 1);
                FreeProws(rows);
                assert_eq!(UlRelease(tbl), 0);
            }

            // CompareEntryIDs (slot 10) with unaligned byte slices
            let a = [0xFFu8, 1, 2, 3, 4];
            let b = [0x00u8, 1, 2, 3, 4];
            let c = [0x00u8, 1, 2, 3, 9];
            let mut eq: ULONG = 0;
            assert_eq!(
                v::call(
                    out_sess,
                    10,
                    &[
                        4,
                        a.as_ptr().add(1) as u64,
                        4,
                        b.as_ptr().add(1) as u64,
                        0,
                        ptr::addr_of_mut!(eq) as u64,
                    ],
                ),
                Ok(S_OK)
            );
            assert_eq!(eq, TRUE as ULONG);
            assert_eq!(
                v::call(
                    out_sess,
                    10,
                    &[
                        4,
                        a.as_ptr().add(1) as u64,
                        4,
                        c.as_ptr().add(1) as u64,
                        0,
                        ptr::addr_of_mut!(eq) as u64,
                    ],
                ),
                Ok(S_OK)
            );
            assert_eq!(eq, FALSE as ULONG);

            // EnumAdrTypes (slot 15) & QueryIdentity (slot 16)
            let mut n_types: ULONG = 0;
            let mut adr_types: *mut LPSTR = ptr::null_mut();
            assert_eq!(
                v::call(
                    out_sess,
                    15,
                    &[
                        0,
                        ptr::addr_of_mut!(n_types) as u64,
                        ptr::addr_of_mut!(adr_types) as u64,
                    ],
                ),
                Ok(S_OK)
            );
            assert_eq!(n_types, 1);
            assert_eq!(strings::from_ansi(adr_types.read_unaligned().cast_const()), "SMTP");
            assert_eq!(MAPIFreeBuffer(adr_types.cast()), 0);

            let mut id_cb: ULONG = 0;
            let mut id_ptr: *mut u8 = ptr::null_mut();
            assert_eq!(
                v::call(
                    out_sess,
                    16,
                    &[ptr::addr_of_mut!(id_cb) as u64, ptr::addr_of_mut!(id_ptr) as u64],
                ),
                Ok(S_OK)
            );
            assert_eq!(id_cb, 28);
            assert!(!id_ptr.is_null());
            assert_eq!(MAPIFreeBuffer(id_ptr.cast()), 0);

            // OpenProfileSection (slot 7) persists properties per MAPIUID
            let uid = [0x42u8; 16];
            let mut sect1: LPVOID = ptr::null_mut();
            assert_eq!(
                v::call(
                    out_sess,
                    7,
                    &[uid.as_ptr() as u64, 0, 0, ptr::addr_of_mut!(sect1) as u64],
                ),
                Ok(S_OK)
            );
            let p = prop_long((0x6601 << 16) | PT_LONG, 0x1234_5678);
            assert_eq!(HrSetOneProp(sect1, &p), S_OK);
            let mut sect2: LPVOID = ptr::null_mut();
            assert_eq!(
                v::call(
                    out_sess,
                    7,
                    &[uid.as_ptr() as u64, 0, 0, ptr::addr_of_mut!(sect2) as u64],
                ),
                Ok(S_OK)
            );
            let mut got: *mut SPropValue = ptr::null_mut();
            assert_eq!(HrGetOneProp(sect2, p.ulPropTag, &mut got), S_OK);
            assert_eq!(ptr::read_unaligned(got).u4(), 0x1234_5678);
            assert_eq!(MAPIFreeBuffer(got.cast()), 0);
            assert_eq!(UlRelease(sect2), 2);
            assert_eq!(UlRelease(sect1), 1);

            // Logoff (slot 17) invalidates subsequent calls cleanly
            assert_eq!(v::call(out_sess, 17, &[0, 0, 0]), Ok(S_OK));
            let mut dummy_tbl: LPVOID = ptr::null_mut();
            assert_eq!(
                v::call(out_sess, 4, &[0, ptr::addr_of_mut!(dummy_tbl) as u64]),
                Err(MAPI_E_INVALID_OBJECT)
            );
            assert_eq!(UlRelease(out_sess), 0);
            assert_eq!(MAPILogoff(lh, 0, 0, 0), SUCCESS_SUCCESS);

            // CMC logon -> ScMAPIXFromCMC
            let mut cmc_sess: u32 = 0;
            assert_eq!(
                cmc_logon(
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    0,
                    100,
                    0,
                    &mut cmc_sess,
                    ptr::null_mut(),
                ),
                0
            );
            let mut cmc_mapix: LPVOID = ptr::null_mut();
            assert_eq!(ScMAPIXFromCMC(cmc_sess, 0, ptr::null(), &mut cmc_mapix), S_OK);
            assert!(!cmc_mapix.is_null());
            assert_eq!(UlRelease(cmc_mapix), 0);
            assert_eq!(cmc_logoff(cmc_sess, 0, 0, ptr::null_mut()), 0);
            assert_eq!(
                ScMAPIXFromCMC(cmc_sess, 0, ptr::null(), &mut cmc_mapix),
                MAPI_E_LOGON_FAILED
            );
        }
    }
}
