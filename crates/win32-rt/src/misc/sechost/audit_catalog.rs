//! Read-only Windows security audit category and subcategory metadata catalog.
//!
//! Category and subcategory GUIDs and Win64 prototypes follow Windows SDK
//! `ntsecapi.h` (`AuditEnumerateCategories`, `AuditEnumerateSubCategories`,
//! `AuditLookupCategoryNameW`, `AuditLookupSubCategoryNameW`, `AuditFree`) and
//! Microsoft Learn documentation. No host audit policy is queried or modified.

use crate::kernel32::memory::inaccessible;
use crate::types::err::*;
use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::{LazyLock, Mutex};

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> [u8; 16] {
    let b1 = d1.to_le_bytes();
    let b2 = d2.to_le_bytes();
    let b3 = d3.to_le_bytes();
    [
        b1[0], b1[1], b1[2], b1[3], b2[0], b2[1], b3[0], b3[1], d4[0], d4[1], d4[2], d4[3],
        d4[4], d4[5], d4[6], d4[7],
    ]
}

const CAT_TAIL: [u8; 8] = [0xbe, 0xd3, 0x50, 0x50, 0x54, 0x50, 0x30, 0x30];

const fn cat_guid(d1: u32) -> [u8; 16] {
    guid(d1, 0x797a, 0x11d9, CAT_TAIL)
}

const fn sub_guid(d1: u32) -> [u8; 16] {
    guid(d1, 0x69ae, 0x11d9, CAT_TAIL)
}

struct AuditCategory {
    id: [u8; 16],
    name: &'static str,
}

struct AuditSubCategory {
    id: [u8; 16],
    category_index: usize,
    name: &'static str,
}

static CATEGORIES: &[AuditCategory] = &[
    AuditCategory { id: cat_guid(0x69979848), name: "System" },
    AuditCategory { id: cat_guid(0x69979849), name: "Logon/Logoff" },
    AuditCategory { id: cat_guid(0x6997984a), name: "Object Access" },
    AuditCategory { id: cat_guid(0x6997984b), name: "Privilege Use" },
    AuditCategory { id: cat_guid(0x6997984c), name: "Detailed Tracking" },
    AuditCategory { id: cat_guid(0x6997984d), name: "Policy Change" },
    AuditCategory { id: cat_guid(0x6997984e), name: "Account Management" },
    AuditCategory { id: cat_guid(0x6997984f), name: "DS Access" },
    AuditCategory { id: cat_guid(0x69979850), name: "Account Logon" },
];

static SUBCATEGORIES: &[AuditSubCategory] = &[
    // 0: System
    AuditSubCategory { id: sub_guid(0x0cce9210), category_index: 0, name: "Security State Change" },
    AuditSubCategory { id: sub_guid(0x0cce9211), category_index: 0, name: "Security System Extension" },
    AuditSubCategory { id: sub_guid(0x0cce9212), category_index: 0, name: "System Integrity" },
    AuditSubCategory { id: sub_guid(0x0cce9213), category_index: 0, name: "IPsec Driver" },
    AuditSubCategory { id: sub_guid(0x0cce9214), category_index: 0, name: "Other System Events" },
    // 1: Logon/Logoff
    AuditSubCategory { id: sub_guid(0x0cce9215), category_index: 1, name: "Logon" },
    AuditSubCategory { id: sub_guid(0x0cce9216), category_index: 1, name: "Logoff" },
    AuditSubCategory { id: sub_guid(0x0cce9217), category_index: 1, name: "Account Lockout" },
    AuditSubCategory { id: sub_guid(0x0cce9218), category_index: 1, name: "IPsec Main Mode" },
    AuditSubCategory { id: sub_guid(0x0cce9219), category_index: 1, name: "IPsec Quick Mode" },
    AuditSubCategory { id: sub_guid(0x0cce921a), category_index: 1, name: "IPsec Extended Mode" },
    AuditSubCategory { id: sub_guid(0x0cce921b), category_index: 1, name: "Special Logon" },
    AuditSubCategory { id: sub_guid(0x0cce921c), category_index: 1, name: "Other Logon/Logoff Events" },
    AuditSubCategory { id: sub_guid(0x0cce9243), category_index: 1, name: "Network Policy Server" },
    AuditSubCategory { id: sub_guid(0x0cce9247), category_index: 1, name: "User / Device Claims" },
    AuditSubCategory { id: sub_guid(0x0cce9249), category_index: 1, name: "Group Membership" },
    // 2: Object Access
    AuditSubCategory { id: sub_guid(0x0cce921d), category_index: 2, name: "File System" },
    AuditSubCategory { id: sub_guid(0x0cce921e), category_index: 2, name: "Registry" },
    AuditSubCategory { id: sub_guid(0x0cce921f), category_index: 2, name: "Kernel Object" },
    AuditSubCategory { id: sub_guid(0x0cce9220), category_index: 2, name: "SAM" },
    AuditSubCategory { id: sub_guid(0x0cce9221), category_index: 2, name: "Certification Services" },
    AuditSubCategory { id: sub_guid(0x0cce9222), category_index: 2, name: "Application Generated" },
    AuditSubCategory { id: sub_guid(0x0cce9223), category_index: 2, name: "Handle Manipulation" },
    AuditSubCategory { id: sub_guid(0x0cce9224), category_index: 2, name: "File Share" },
    AuditSubCategory { id: sub_guid(0x0cce9225), category_index: 2, name: "Filtering Platform Packet Drop" },
    AuditSubCategory { id: sub_guid(0x0cce9226), category_index: 2, name: "Filtering Platform Connection" },
    AuditSubCategory { id: sub_guid(0x0cce9227), category_index: 2, name: "Other Object Access Events" },
    AuditSubCategory { id: sub_guid(0x0cce9244), category_index: 2, name: "Detailed File Share" },
    AuditSubCategory { id: sub_guid(0x0cce9245), category_index: 2, name: "Removable Storage" },
    AuditSubCategory { id: sub_guid(0x0cce9246), category_index: 2, name: "Central Policy Staging" },
    // 3: Privilege Use
    AuditSubCategory { id: sub_guid(0x0cce9228), category_index: 3, name: "Sensitive Privilege Use" },
    AuditSubCategory { id: sub_guid(0x0cce9229), category_index: 3, name: "Non Sensitive Privilege Use" },
    AuditSubCategory { id: sub_guid(0x0cce922a), category_index: 3, name: "Other Privilege Use Events" },
    // 4: Detailed Tracking
    AuditSubCategory { id: sub_guid(0x0cce922b), category_index: 4, name: "Process Creation" },
    AuditSubCategory { id: sub_guid(0x0cce922c), category_index: 4, name: "Process Termination" },
    AuditSubCategory { id: sub_guid(0x0cce922d), category_index: 4, name: "DPAPI Activity" },
    AuditSubCategory { id: sub_guid(0x0cce922e), category_index: 4, name: "RPC Events" },
    AuditSubCategory { id: sub_guid(0x0cce9248), category_index: 4, name: "Plug and Play Events" },
    AuditSubCategory { id: sub_guid(0x0cce924a), category_index: 4, name: "Token Right Adjusted Events" },
    // 5: Policy Change
    AuditSubCategory { id: sub_guid(0x0cce922f), category_index: 5, name: "Audit Policy Change" },
    AuditSubCategory { id: sub_guid(0x0cce9230), category_index: 5, name: "Authentication Policy Change" },
    AuditSubCategory { id: sub_guid(0x0cce9231), category_index: 5, name: "Authorization Policy Change" },
    AuditSubCategory { id: sub_guid(0x0cce9232), category_index: 5, name: "MPSSVC Rule-Level Policy Change" },
    AuditSubCategory { id: sub_guid(0x0cce9233), category_index: 5, name: "Filtering Platform Policy Change" },
    AuditSubCategory { id: sub_guid(0x0cce9234), category_index: 5, name: "Other Policy Change Events" },
    // 6: Account Management
    AuditSubCategory { id: sub_guid(0x0cce9235), category_index: 6, name: "User Account Management" },
    AuditSubCategory { id: sub_guid(0x0cce9236), category_index: 6, name: "Computer Account Management" },
    AuditSubCategory { id: sub_guid(0x0cce9237), category_index: 6, name: "Security Group Management" },
    AuditSubCategory { id: sub_guid(0x0cce9238), category_index: 6, name: "Distribution Group Management" },
    AuditSubCategory { id: sub_guid(0x0cce9239), category_index: 6, name: "Application Group Management" },
    AuditSubCategory { id: sub_guid(0x0cce923a), category_index: 6, name: "Other Account Management Events" },
    // 7: DS Access
    AuditSubCategory { id: sub_guid(0x0cce923b), category_index: 7, name: "Directory Service Access" },
    AuditSubCategory { id: sub_guid(0x0cce923c), category_index: 7, name: "Directory Service Changes" },
    AuditSubCategory { id: sub_guid(0x0cce923d), category_index: 7, name: "Directory Service Replication" },
    AuditSubCategory { id: sub_guid(0x0cce923e), category_index: 7, name: "Detailed Directory Service Replication" },
    // 8: Account Logon
    AuditSubCategory { id: sub_guid(0x0cce923f), category_index: 8, name: "Credential Validation" },
    AuditSubCategory { id: sub_guid(0x0cce9240), category_index: 8, name: "Kerberos Service Ticket Operations" },
    AuditSubCategory { id: sub_guid(0x0cce9241), category_index: 8, name: "Other Account Logon Events" },
    AuditSubCategory { id: sub_guid(0x0cce9242), category_index: 8, name: "Kerberos Authentication Service" },
];

static AUDIT_ALLOCS: LazyLock<Mutex<HashSet<usize>>> = LazyLock::new(Mutex::default);

pub(crate) unsafe fn alloc_audit_bytes(bytes: &[u8]) -> Result<*mut u8, u32> {
    let size = bytes.len().max(1);
    let ptr = crate::heap::alloc(size, false).cast::<u8>();
    if ptr.is_null() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
    }
    AUDIT_ALLOCS.lock().unwrap().insert(ptr as usize);
    Ok(ptr)
}

pub(crate) unsafe fn alloc_audit_zeroed(size: usize) -> Result<*mut u8, u32> {
    let ptr = crate::heap::alloc(size.max(1), true).cast::<u8>();
    if ptr.is_null() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    AUDIT_ALLOCS.lock().unwrap().insert(ptr as usize);
    Ok(ptr)
}

pub(crate) unsafe fn read_guid(ptr: *const u8) -> Result<[u8; 16], u32> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if inaccessible(ptr as usize, 16, false).is_some() {
        return Err(ERROR_NOACCESS);
    }
    let mut out = [0u8; 16];
    for (i, b) in out.iter_mut().enumerate() {
        *b = ptr.add(i).read_unaligned();
    }
    Ok(out)
}

pub(crate) fn category_guid_from_id(id: u32) -> Option<[u8; 16]> {
    CATEGORIES.get(id as usize).map(|c| c.id)
}

pub(crate) fn category_id_from_guid(cat_guid: &[u8; 16]) -> Option<u32> {
    CATEGORIES
        .iter()
        .position(|c| &c.id == cat_guid)
        .map(|idx| idx as u32)
}

pub(crate) fn category_guid_for_subcategory(sub_guid: &[u8; 16]) -> Option<[u8; 16]> {
    SUBCATEGORIES
        .iter()
        .find(|s| &s.id == sub_guid)
        .and_then(|s| category_guid_from_id(s.category_index as u32))
}

pub(crate) fn category_name(cat_guid: &[u8; 16]) -> Option<&'static str> {
    CATEGORIES.iter().find(|c| &c.id == cat_guid).map(|c| c.name)
}

pub(crate) fn subcategory_name(sub_guid: &[u8; 16]) -> Option<&'static str> {
    SUBCATEGORIES
        .iter()
        .find(|s| &s.id == sub_guid)
        .map(|s| s.name)
}

pub unsafe extern "win64" fn AuditFree(buffer: *mut c_void) {
    if buffer.is_null() {
        return;
    }
    if AUDIT_ALLOCS.lock().unwrap().remove(&(buffer as usize)) {
        crate::heap::free(buffer);
    }
}

pub unsafe extern "win64" fn AuditEnumerateCategories(
    categories: *mut *mut u8,
    count_returned: *mut u32,
) -> u8 {
    if categories.is_null()
        || count_returned.is_null()
        || inaccessible(categories as usize, 8, true).is_some()
        || inaccessible(count_returned as usize, 4, true).is_some()
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut buf = Vec::with_capacity(CATEGORIES.len() * 16);
    for cat in CATEGORIES {
        buf.extend_from_slice(&cat.id);
    }
    match alloc_audit_bytes(&buf) {
        Ok(ptr) => {
            categories.write_unaligned(ptr);
            count_returned.write_unaligned(CATEGORIES.len() as u32);
            1
        }
        Err(e) => {
            crate::teb::set_last_error(e);
            0
        }
    }
}

pub unsafe extern "win64" fn AuditEnumerateSubCategories(
    category_guid: *const u8,
    retrieve_all: u8,
    subcategories: *mut *mut u8,
    count_returned: *mut u32,
) -> u8 {
    if subcategories.is_null()
        || count_returned.is_null()
        || inaccessible(subcategories as usize, 8, true).is_some()
        || inaccessible(count_returned as usize, 4, true).is_some()
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let filter_index = if retrieve_all != 0 {
        None
    } else {
        let id = match read_guid(category_guid) {
            Ok(g) => g,
            Err(e) => {
                crate::teb::set_last_error(e);
                return 0;
            }
        };
        let Some(idx) = category_id_from_guid(&id) else {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return 0;
        };
        Some(idx as usize)
    };
    let mut buf = Vec::new();
    let mut count = 0u32;
    for sub in SUBCATEGORIES {
        if filter_index.is_none_or(|idx| sub.category_index == idx) {
            buf.extend_from_slice(&sub.id);
            count += 1;
        }
    }
    match alloc_audit_bytes(&buf) {
        Ok(ptr) => {
            subcategories.write_unaligned(ptr);
            count_returned.write_unaligned(count);
            1
        }
        Err(e) => {
            crate::teb::set_last_error(e);
            0
        }
    }
}

unsafe fn lookup_name(
    target_guid: *const u8,
    out_name: *mut *mut u16,
    find: impl FnOnce([u8; 16]) -> Option<&'static str>,
) -> u8 {
    if out_name.is_null() || inaccessible(out_name as usize, 8, true).is_some() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let id = match read_guid(target_guid) {
        Ok(g) => g,
        Err(e) => {
            crate::teb::set_last_error(e);
            return 0;
        }
    };
    let Some(name) = find(id) else {
        crate::teb::set_last_error(ERROR_FILE_NOT_FOUND);
        return 0;
    };
    let units = crate::strings::to_wide_z(name);
    let bytes: Vec<u8> = units.into_iter().flat_map(u16::to_le_bytes).collect();
    match alloc_audit_bytes(&bytes) {
        Ok(ptr) => {
            out_name.write_unaligned(ptr.cast::<u16>());
            1
        }
        Err(e) => {
            crate::teb::set_last_error(e);
            0
        }
    }
}

pub unsafe extern "win64" fn AuditLookupCategoryNameW(
    category_guid: *const u8,
    category_name_out: *mut *mut u16,
) -> u8 {
    lookup_name(category_guid, category_name_out, |id| category_name(&id))
}

pub unsafe extern "win64" fn AuditLookupSubCategoryNameW(
    subcategory_guid: *const u8,
    subcategory_name_out: *mut *mut u16,
) -> u8 {
    lookup_name(subcategory_guid, subcategory_name_out, |id| {
        subcategory_name(&id)
    })
}
