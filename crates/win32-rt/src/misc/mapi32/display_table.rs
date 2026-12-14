//! Local MAPI `BuildDisplayTable` over `CreateTable` (`ITableData` /
//! `IMAPITable`).
//!
//! ABI and `DTPAGE` / `DTCTL` / `DTBL*` layouts from MinGW-w64 public-domain
//! `mapiutil.h` and `mapidefs.h` plus Microsoft Learn `BuildDisplayTable`.
//! Constructs a queryable `IMAPITable` (and optional `ITableData`) from
//! caller-provided `DTPAGE` / `DTCTL` structures. Dialog template resource
//! parsing (`hInstance` / `lpszResourceName`) is not implemented, so control
//! geometry columns (`PR_XPOS`, `PR_YPOS`, `PR_DELTAX`, `PR_DELTAY`) default
//! to 0.

use super::values::{self as v, out};
use super::*;
use crate::kernel32::memory::read_terminated_bytes;
use std::mem::size_of;

const PR_ROWID: ULONG = 0x3000_0003;
const PR_CONTROL_FLAGS: ULONG = 0x3F00_0003;
const PR_CONTROL_STRUCTURE: ULONG = 0x3F01_0102;
const PR_CONTROL_TYPE: ULONG = 0x3F02_0003;
const PR_DELTAX: ULONG = 0x3F03_0003;
const PR_DELTAY: ULONG = 0x3F04_0003;
const PR_XPOS: ULONG = 0x3F05_0003;
const PR_YPOS: ULONG = 0x3F06_0003;
const PR_CONTROL_ID: ULONG = 0x3F07_0102;

const DTCT_LABEL: ULONG = 0;
const DTCT_EDIT: ULONG = 1;
const DTCT_LBX: ULONG = 2;
const DTCT_COMBOBOX: ULONG = 3;
const DTCT_DDLBX: ULONG = 4;
const DTCT_CHECKBOX: ULONG = 5;
const DTCT_GROUPBOX: ULONG = 6;
const DTCT_BUTTON: ULONG = 7;
const DTCT_PAGE: ULONG = 8;
const DTCT_RADIOBUTTON: ULONG = 9;
const DTCT_MVLISTBOX: ULONG = 11;
const DTCT_MVDDLBX: ULONG = 12;

const MAX_PAGES: usize = 64;
const MAX_CONTROLS_PER_PAGE: usize = 1024;
const MAX_CTL_BLOB: usize = 64 * 1024;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DTCTL {
    pub ulCtlType: ULONG,
    pub ulCtlFlags: ULONG,
    pub lpbNotif: *const u8,
    pub cbNotif: ULONG,
    pub _pad1: ULONG,
    pub lpszFilter: LPCSTR,
    pub ulItemID: ULONG,
    pub _pad2: ULONG,
    pub ctl: LPVOID,
}
const _: () = assert!(size_of::<DTCTL>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DTPAGE {
    pub cctl: ULONG,
    pub _pad: ULONG,
    pub lpszResourceName: LPCSTR,
    pub component_or_id: usize,
    pub lpctl: *const DTCTL,
}
const _: () = assert!(size_of::<DTPAGE>() == 32);

unsafe fn ctl_string_end(base: *const u8, offset: u32, unicode: bool) -> Result<usize, HRESULT> {
    if offset == 0 {
        return Ok(0);
    }
    let off = offset as usize;
    if off >= MAX_CTL_BLOB {
        return Err(E_INVALIDARG);
    }
    let p = base.add(off) as usize;
    let bytes = if unicode {
        read_terminated_bytes::<2>(p, MAX_CTL_BLOB - off).map_err(|_| E_INVALIDARG)?
    } else {
        read_terminated_bytes::<1>(p, MAX_CTL_BLOB - off).map_err(|_| E_INVALIDARG)?
    };
    let nul = if unicode { 2 } else { 1 };
    off.checked_add(bytes.len())
        .and_then(|n| n.checked_add(nul))
        .ok_or(E_INVALIDARG)
}

unsafe fn serialize_control_struct(
    ctl_type: ULONG,
    ctl_ptr: LPVOID,
    unicode: bool,
) -> Result<Vec<u8>, HRESULT> {
    if ctl_ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    let base = ctl_ptr.cast::<u8>();
    let (fixed_size, str_offsets): (usize, [usize; 2]) = match ctl_type {
        DTCT_LABEL | DTCT_GROUPBOX => (8, [0, usize::MAX]),
        DTCT_EDIT => (16, [0, usize::MAX]),
        DTCT_LBX => (12, [usize::MAX, usize::MAX]),
        DTCT_COMBOBOX => (20, [0, usize::MAX]),
        DTCT_DDLBX => (16, [usize::MAX, usize::MAX]),
        DTCT_CHECKBOX | DTCT_BUTTON => (12, [0, usize::MAX]),
        DTCT_PAGE => (16, [0, 8]),
        DTCT_RADIOBUTTON => (20, [0, usize::MAX]),
        DTCT_MVLISTBOX | DTCT_MVDDLBX => (8, [usize::MAX, usize::MAX]),
        _ => return Err(E_INVALIDARG),
    };
    if !validation::readable(base as usize, fixed_size) {
        return Err(E_INVALIDARG);
    }
    let mut total = fixed_size;
    for off_pos in str_offsets {
        if off_pos != usize::MAX {
            let rel = ptr::read_unaligned(base.add(off_pos).cast::<u32>());
            if rel != 0 {
                let end = ctl_string_end(base, rel, unicode)?;
                total = total.max(end);
            }
        }
    }
    if total > MAX_CTL_BLOB || !validation::readable(base as usize, total) {
        return Err(E_INVALIDARG);
    }
    let mut blob = vec![0u8; total];
    copy_bytes(base, blob.as_mut_ptr(), total);
    Ok(blob)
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

fn prop_bin(tag: ULONG, bytes: &mut [u8]) -> SPropValue {
    let mut p = SPropValue {
        ulPropTag: tag,
        dwAlignPad: 0,
        value: [0u8; 16],
    };
    p.set_bin(bytes.len() as ULONG, bytes.as_mut_ptr());
    p
}

#[repr(C)]
struct DisplayColumns {
    c_values: ULONG,
    tags: [ULONG; 9],
}

pub(crate) unsafe extern "win64" fn BuildDisplayTable(
    lp_allocate_buffer: LPVOID,
    lp_allocate_more: LPVOID,
    lp_free_buffer: LPVOID,
    _lp_malloc: LPVOID,
    _h_instance: LPVOID,
    c_pages: UINT,
    lp_page: *const DTPAGE,
    ul_flags: ULONG,
    lpp_table: *mut LPVOID,
    lpp_tbl_data: *mut LPVOID,
) -> HRESULT {
    if !out(lpp_table) {
        return E_INVALIDARG;
    }
    write_null_out(lpp_table);
    if !lpp_tbl_data.is_null() {
        if !out(lpp_tbl_data) {
            return E_INVALIDARG;
        }
        write_null_out(lpp_tbl_data);
    }
    if c_pages == 0
        || (c_pages as usize) > MAX_PAGES
        || lp_page.is_null()
        || !validation::readable(lp_page as usize, (c_pages as usize) * size_of::<DTPAGE>())
    {
        return E_INVALIDARG;
    }
    if ul_flags & !MAPI_UNICODE != 0 {
        return E_INVALIDARG;
    }
    let unicode = ul_flags & MAPI_UNICODE != 0;

    let columns = DisplayColumns {
        c_values: 9,
        tags: [
            PR_ROWID,
            PR_CONTROL_TYPE,
            PR_CONTROL_FLAGS,
            PR_CONTROL_STRUCTURE,
            PR_CONTROL_ID,
            PR_XPOS,
            PR_YPOS,
            PR_DELTAX,
            PR_DELTAY,
        ],
    };
    let mut tbl_data: LPVOID = ptr::null_mut();
    let hr = CreateTable(
        ptr::null(),
        lp_allocate_buffer,
        lp_allocate_more,
        lp_free_buffer,
        ptr::null_mut(),
        0,
        PR_ROWID,
        ptr::addr_of!(columns).cast(),
        &mut tbl_data,
    );
    if hr != S_OK {
        return hr;
    }

    let mut row_id: ULONG = 1;
    let build_res: Result<(), HRESULT> = (|| {
        for p_idx in 0..(c_pages as usize) {
            let page = ptr::read_unaligned(lp_page.add(p_idx));
            let cctl = page.cctl as usize;
            if cctl > MAX_CONTROLS_PER_PAGE {
                return Err(E_INVALIDARG);
            }
            if cctl == 0 {
                continue;
            }
            if page.lpctl.is_null()
                || !validation::readable(page.lpctl as usize, cctl * size_of::<DTCTL>())
            {
                return Err(E_INVALIDARG);
            }
            for c_idx in 0..cctl {
                let ctl = ptr::read_unaligned(page.lpctl.add(c_idx));
                let mut struct_blob = serialize_control_struct(ctl.ulCtlType, ctl.ctl, unicode)?;
                let mut notif_blob = if ctl.cbNotif > 0 {
                    if ctl.lpbNotif.is_null()
                        || (ctl.cbNotif as usize) > MAX_CTL_BLOB
                        || !validation::readable(ctl.lpbNotif as usize, ctl.cbNotif as usize)
                    {
                        return Err(E_INVALIDARG);
                    }
                    let mut b = vec![0u8; ctl.cbNotif as usize];
                    copy_bytes(ctl.lpbNotif, b.as_mut_ptr(), ctl.cbNotif as usize);
                    b
                } else {
                    Vec::new()
                };

                let mut props = [
                    prop_long(PR_ROWID, row_id),
                    prop_long(PR_CONTROL_TYPE, ctl.ulCtlType),
                    prop_long(PR_CONTROL_FLAGS, ctl.ulCtlFlags),
                    prop_bin(PR_CONTROL_STRUCTURE, &mut struct_blob),
                    prop_bin(PR_CONTROL_ID, &mut notif_blob),
                    prop_long(PR_XPOS, 0),
                    prop_long(PR_YPOS, 0),
                    prop_long(PR_DELTAX, 0),
                    prop_long(PR_DELTAY, 0),
                ];
                let row = SRow {
                    ulAdrEntryPad: 0,
                    cValues: props.len() as ULONG,
                    lpProps: props.as_mut_ptr(),
                };
                // ITableData::HrModifyRow is vtable slot 4.
                v::call(tbl_data, 4, &[ptr::addr_of!(row) as u64])?;
                row_id = row_id.wrapping_add(1);
            }
        }
        Ok(())
    })();

    if let Err(err_hr) = build_res {
        com_call_release(tbl_data);
        return err_hr;
    }

    let mut view: LPVOID = ptr::null_mut();
    // ITableData::HrGetView is vtable slot 3.
    if let Err(err_hr) = v::call(
        tbl_data,
        3,
        &[0, 0, 0, ptr::addr_of_mut!(view) as u64],
    ) {
        com_call_release(tbl_data);
        return err_hr;
    }

    ptr::write_unaligned(lpp_table, view);
    if !lpp_tbl_data.is_null() {
        ptr::write_unaligned(lpp_tbl_data, tbl_data);
    } else {
        com_call_release(tbl_data);
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    struct TestLabel {
        ulb_label: ULONG,
        ul_flags: ULONG,
        text: [u8; 8],
    }

    #[test]
    fn build_display_table_populates_rows_and_validates_args() {
        unsafe {
            let mut label = TestLabel {
                ulb_label: 8,
                ul_flags: 0,
                text: *b"Subject\0",
            };
            let notif = [0x10u8, 0x20, 0x30, 0x40];
            let ctl = DTCTL {
                ulCtlType: DTCT_LABEL,
                ulCtlFlags: 0x01,
                lpbNotif: notif.as_ptr(),
                cbNotif: notif.len() as u32,
                _pad1: 0,
                lpszFilter: ptr::null(),
                ulItemID: 100,
                _pad2: 0,
                ctl: ptr::addr_of_mut!(label).cast(),
            };
            let page = DTPAGE {
                cctl: 1,
                _pad: 0,
                lpszResourceName: ptr::null(),
                component_or_id: 0,
                lpctl: &ctl,
            };
            let mut table: LPVOID = ptr::null_mut();
            let mut tbl_data: LPVOID = ptr::null_mut();
            assert_eq!(
                BuildDisplayTable(
                    MAPIAllocateBuffer as *const () as LPVOID,
                    MAPIAllocateMore as *const () as LPVOID,
                    MAPIFreeBuffer as *const () as LPVOID,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    1,
                    &page,
                    0,
                    &mut table,
                    &mut tbl_data,
                ),
                S_OK
            );
            assert!(!table.is_null());
            assert!(!tbl_data.is_null());

            let mut rows: *mut SRowSet = ptr::null_mut();
            assert_eq!(
                HrQueryAllRows(
                    table,
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    &mut rows
                ),
                S_OK
            );
            assert_eq!(ptr::read_unaligned(rows).cRows, 1);
            let row0 = ptr::read_unaligned(rows).aRow[0];
            assert_eq!(row0.cValues, 9);
            let ctl_type = PpropFindProp(row0.lpProps, row0.cValues, PR_CONTROL_TYPE);
            assert!(!ctl_type.is_null());
            assert_eq!(ptr::read_unaligned(ctl_type).u4(), DTCT_LABEL);
            let ctl_struct = PpropFindProp(row0.lpProps, row0.cValues, PR_CONTROL_STRUCTURE);
            assert!(!ctl_struct.is_null());
            assert_eq!(ptr::read_unaligned(ctl_struct).bin().cb, 16);

            FreeProws(rows);
            com_call_release(table);
            com_call_release(tbl_data);

            // Invalid control type fails cleanly.
            let bad_ctl = DTCTL {
                ulCtlType: 99,
                ..ctl
            };
            let bad_page = DTPAGE {
                lpctl: &bad_ctl,
                ..page
            };
            assert_eq!(
                BuildDisplayTable(
                    MAPIAllocateBuffer as *const () as LPVOID,
                    MAPIAllocateMore as *const () as LPVOID,
                    MAPIFreeBuffer as *const () as LPVOID,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    1,
                    &bad_page,
                    0,
                    &mut table,
                    ptr::null_mut(),
                ),
                E_INVALIDARG
            );
        }
    }
}
