//! Structural validation of Win64 MAPI data. ABI from Wine 12.0-rc2
//! include/{mapival,mapidefs,mapitags}.h and dlls/{mapi32,mapistub}/*.spec.
//! Copyright 1998 Justin Bradford, 2004 Jon Griffiths, 2009 Owen Rudge
//! for CodeWeavers. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//! These exports are stubs in Wine. Validate the structures directly,
//! including all nested arrays before dereferencing their elements.

use super::*;
use crate::kernel32::memory::inaccessible;

pub(super) fn readable(addr: usize, len: usize) -> bool {
    len == 0 || (addr != 0 && inaccessible(addr, len, false).is_none())
}

pub(super) fn writable(addr: usize, len: usize) -> bool {
    len == 0 || (addr != 0 && inaccessible(addr, len, true).is_none())
}

// Strings can start on an odd address, even in the last byte of a page.
// Probe one readable chunk at a time, including a straddling WCHAR.
pub(super) unsafe fn string_bytes(start: usize, wide: bool) -> Option<usize> {
    let width = if wide { 2 } else { 1 };
    let mut address = start;
    loop {
        let count = ((4096 - (address & 4095)) / width).max(1);
        if !readable(address, count * width) {
            return None;
        }
        for _ in 0..count {
            let end = if wide {
                (address as *const u16).read_unaligned() == 0
            } else {
                (address as *const u8).read() == 0
            };
            address = address.checked_add(width)?;
            if address - start > u32::MAX as usize {
                return None;
            }
            if end {
                return Some(address - start);
            }
        }
    }
}

pub(crate) unsafe extern "win64" fn FBadRglpNameID(
    names: *const *const MAPINAMEID,
    count: ULONG,
) -> BOOL {
    if !readable(names as usize, count as usize * 8) {
        return TRUE;
    }
    for i in 0..count as usize {
        let name = names.add(i).read_unaligned();
        if !readable(name as usize, size_of::<MAPINAMEID>()) {
            return TRUE;
        }
        let guid = ptr::addr_of!((*name).lpguid).read_unaligned();
        if !readable(guid as usize, 16) {
            return TRUE;
        }
        match ptr::addr_of!((*name).ulKind).read_unaligned() {
            MNID_ID => (),
            MNID_STRING => {
                let text = ptr::addr_of!((*name).kind_raw).read_unaligned();
                if string_bytes(text as usize, true).is_none() {
                    return TRUE;
                }
            }
            _ => return TRUE,
        }
    }
    FALSE
}

const MV_INSTANCE: ULONG = 0x2000;

// MV_INSTANCE is meaningful only for a multi-valued property. The plain
// FBadPropTag helper strips MV_FLAG. Also check that the base type actually
// has an array representation in SPropValue.
pub(super) unsafe fn tag_type(tag: ULONG) -> Option<ULONG> {
    let ty = prop_type(tag);
    let array = ty & !MV_INSTANCE;
    if ty & MV_INSTANCE != 0 && array & MV_FLAG == 0 {
        return None;
    }
    if array & MV_FLAG != 0
        && !matches!(
            array,
            PT_MV_I2
                | PT_MV_LONG
                | PT_MV_I8
                | PT_MV_R4
                | PT_MV_DOUBLE
                | PT_MV_CURRENCY
                | PT_MV_APPTIME
                | PT_MV_SYSTIME
                | PT_MV_CLSID
                | PT_MV_STRING8
                | PT_MV_UNICODE
                | PT_MV_BINARY
        )
    {
        return None;
    }
    (FBadPropTag(tag & !MV_INSTANCE) == 0).then_some(array & !MV_FLAG)
}

pub(crate) unsafe extern "win64" fn FBadSortOrderSet(set: *const u8) -> ULONG {
    if !readable(set as usize, 12) {
        return 1;
    }
    let sorts = set.cast::<u32>().read_unaligned();
    let categories = set.add(4).cast::<u32>().read_unaligned();
    let expanded = set.add(8).cast::<u32>().read_unaligned();
    if expanded > categories
        || categories > sorts
        || !readable(set as usize, 12 + 8 * sorts as usize)
    {
        return 1;
    }
    for i in 0..sorts as usize {
        let order = set.add(12 + i * 8).cast::<u32>();
        let ty = tag_type(order.read_unaligned());
        if matches!(ty, None | Some(PT_ERROR | PT_NULL | PT_OBJECT)) {
            return 1;
        }
        match order.add(1).read_unaligned() {
            0 | 1 => (),
            // SSortOrder allows COMBINE, CATEG_MAX and CATEG_MIN only
            // after a previous category, as documented by Microsoft.
            2 | 4 | 8 if i > 0 && categories > 0 => (),
            _ => return 1,
        }
    }
    0
}

// Win64 SRestriction is a DWORD followed by an eight-aligned union.
// The largest member is SCommentRestriction (count and two pointers).
const RESTRICTION_SIZE: usize = 32;

unsafe fn children(addr: usize) -> Option<(usize, usize)> {
    if !readable(addr, RESTRICTION_SIZE) {
        return None;
    }
    let word = |off: usize| ((addr + off) as *const u32).read_unaligned();
    let pointer = |off: usize| ((addr + off) as *const usize).read_unaligned();
    let ty = word(0);
    let arg = word(8);
    match ty {
        0 | 1 => return Some((pointer(16), arg as usize)), // RES_AND, RES_OR
        2 if arg == 0 => return Some((pointer(16), 1)),    // RES_NOT
        3 | 4 => {
            // RES_CONTENT, RES_PROPERTY
            let tag = tag_type(word(12))?;
            let value = super::notifications::property_type(pointer(16))?;
            if value != tag || matches!(tag, PT_NULL | PT_UNSPECIFIED | PT_OBJECT) {
                return None;
            }
            if ty == 3 {
                let modifiers = FL_IGNORECASE | FL_IGNORENONSPACE | FL_LOOSE;
                if arg & !modifiers > FL_PREFIX
                    || !matches!(tag, PT_STRING8 | PT_UNICODE | PT_BINARY)
                {
                    return None;
                }
            } else if arg > RELOP_RE {
                return None;
            }
        }
        5 if arg <= RELOP_RE => {
            // RES_COMPAREPROPS
            if tag_type(word(12))? != tag_type(word(16))? {
                return None;
            }
        }
        6 if arg <= 1 && tag_type(word(12))? == PT_LONG => (), // RES_BITMASK, BMR_EQZ / BMR_NEZ
        7 if arg <= RELOP_NE => {
            tag_type(word(12))?;
        } // RES_SIZE
        8 if arg == 0 && word(16) == 0 => {
            tag_type(word(12))?;
        } // RES_EXIST
        9 if matches!(arg, 0x0e12_000d | 0x0e13_000d) => {
            // PR_MESSAGE_RECIPIENTS / ATTACHMENTS
            return Some((pointer(16), 1));
        }
        10 => {
            // RES_COMMENT has an optional subrestriction.
            let props = pointer(24);
            let stride = size_of::<SPropValue>();
            if !readable(props, arg as usize * stride) {
                return None;
            }
            for i in 0..arg as usize {
                super::notifications::property_type(props + i * stride)?;
            }
            let nested = pointer(16);
            return Some((nested, usize::from(nested != 0)));
        }
        _ => return None,
    }
    Some((0, 0))
}

// Traverse iteratively. Sharing an already checked child is legal, while a
// reference to an ancestor is a cycle. Keep one cursor per active list so a
// guest-provided count never determines a host stack or allocation size.
unsafe fn restriction_tree(root: usize) -> Option<()> {
    struct Frame {
        addr: usize,
        remaining: usize,
        parent: Option<usize>,
    }
    let mut stack = vec![Frame {
        addr: root,
        remaining: 1,
        parent: None,
    }];
    let mut complete = HashMap::new();
    while let Some(frame) = stack.last_mut() {
        if frame.remaining == 0 {
            if let Some(parent) = frame.parent {
                *complete.get_mut(&parent)? = true;
            }
            stack.pop();
            continue;
        }
        let addr = frame.addr;
        frame.remaining -= 1;
        frame.addr = addr.checked_add(RESTRICTION_SIZE)?;
        match complete.get(&addr) {
            Some(true) => continue,
            Some(false) => return None,
            None => (),
        }
        let (child, count) = children(addr)?;
        if !readable(child, count * RESTRICTION_SIZE) {
            return None;
        }
        complete.try_reserve(1).ok()?;
        complete.insert(addr, count == 0);
        if count != 0 {
            stack.try_reserve(1).ok()?;
            stack.push(Frame {
                addr: child,
                remaining: count,
                parent: Some(addr),
            });
        }
    }
    Some(())
}

pub(crate) unsafe extern "win64" fn FBadRestriction(restriction: *const u8) -> ULONG {
    restriction_tree(restriction as usize).is_none() as ULONG
}

#[cfg(test)]
mod tests {
    use super::*;

    type Check = unsafe extern "win64" fn(*const u8) -> ULONG;
    type CheckNames = unsafe extern "win64" fn(*const *const MAPINAMEID, ULONG) -> BOOL;

    fn binding(name: &str, ordinal: u16, target: *const ()) -> *const () {
        for dll in ["mapi32.dll", "mapistub.dll"] {
            assert_eq!(crate::lookup(dll, name), Some(target));
            assert_eq!(crate::lookup_ordinal(dll, ordinal), Some(target));
        }
        target
    }

    fn word(bytes: &mut [u8], off: usize, value: u32) {
        bytes[off..off + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn address(bytes: &mut [u8], off: usize, value: usize) {
        bytes[off..off + 8].copy_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn named_properties_check_guid_kind_and_string_storage() {
        unsafe {
            let entry: CheckNames = FBadRglpNameID;
            let check = std::mem::transmute::<*const (), CheckNames>(binding(
                "FBadRglpNameID@8",
                178,
                entry as *const (),
            ));
            assert_eq!(check(ptr::null(), 0), FALSE);
            assert_eq!(check(ptr::null(), 1), TRUE);
            let guid = [0u8; 16];
            let text = [0u8, 0x41, 0, 0, 0];
            let mut raw = [0xa5u8; 25];
            let name = &mut raw[1..];
            address(name, 0, guid.as_ptr() as usize);
            word(name, 8, MNID_ID);
            word(name, 16, 42);
            let mut slots = [0u8; 17];
            address(&mut slots, 1, name.as_ptr() as usize);
            address(&mut slots, 9, name.as_ptr() as usize);
            let array = slots.as_ptr().add(1).cast();
            assert_eq!(check(array, 2), FALSE);
            word(name, 8, MNID_STRING);
            address(name, 16, text.as_ptr().add(1) as usize);
            assert_eq!(check(array, 2), FALSE);
            address(name, 16, usize::MAX);
            assert_eq!(check(array, 2), TRUE);
            word(name, 8, 2);
            assert_eq!(check(array, 2), TRUE);
            word(name, 8, MNID_ID);
            address(name, 0, 0);
            assert_eq!(check(array, 1), TRUE);
        }
    }

    #[test]
    fn sort_orders_validate_categories_and_directions() {
        unsafe {
            let entry: Check = FBadSortOrderSet;
            let check = std::mem::transmute::<*const (), Check>(binding(
                "FBadSortOrderSet@4",
                189,
                entry as *const (),
            ));
            let mut raw = [0u8; 29];
            let set = &mut raw[1..];
            let p = set.as_ptr();
            assert_ne!(check(ptr::null()), 0);
            assert_eq!(check(p), 0);
            for (i, v) in [2, 2, 1, 0x3001_001f, 0, 0x3002_3003, 2]
                .into_iter()
                .enumerate()
            {
                word(set, 4 * i, v);
            }
            assert_eq!(check(p), 0);
            for (off, bad) in [
                (4, 3),
                (8, 3),
                (16, 2),
                (24, 5),
                (12, PT_ERROR),
                (20, 0x2003),
                (0, u32::MAX),
            ] {
                let saved = p.add(off).cast::<u32>().read_unaligned();
                word(set, off, bad);
                assert_ne!(check(p), 0, "offset {off}");
                word(set, off, saved);
            }
            assert_eq!(check(p), 0);
            word(set, 8, 0);
            for kind in [2, 4, 8] {
                word(set, 24, kind);
                word(set, 4, 0);
                assert_ne!(check(p), 0);
                word(set, 4, 1);
                assert_eq!(check(p), 0);
            }
        }
    }

    #[test]
    fn nested_filters_accept_shared_children_and_reject_cycles_and_invalid_payloads() {
        unsafe {
            let entry: Check = FBadRestriction;
            let check = std::mem::transmute::<*const (), Check>(binding(
                "FBadRestriction@4",
                191,
                entry as *const (),
            ));
            assert_ne!(check(ptr::null()), 0);
            let mut raw = [0u8; 33];
            let root = &mut raw[1..];
            let ptr = root.as_ptr();
            let mut sub = [0u8; 96];
            let mut prop = [0u8; 24];
            word(&mut prop, 0, 0x3001_001f);
            let value = [65u16, 0];
            address(&mut prop, 8, value.as_ptr() as usize);
            word(root, 8, 3); // AND of content, NOT and a comment sharing the same leaf.
            address(root, 16, sub.as_ptr() as usize);
            word(&mut sub, 0, 3);
            word(&mut sub, 8, FL_PREFIX | FL_IGNORECASE);
            word(&mut sub, 12, 0x3001_001f);
            address(&mut sub, 16, prop.as_ptr() as usize);
            let leaf = sub.as_ptr() as usize;
            word(&mut sub, 32, 2);
            address(&mut sub, 48, leaf);
            word(&mut sub, 64, 10);
            word(&mut sub, 72, 1);
            address(&mut sub, 80, leaf);
            address(&mut sub, 88, prop.as_ptr() as usize);
            assert_eq!(check(ptr), 0);
            address(&mut sub, 80, ptr as usize);
            assert_ne!(check(ptr), 0);
            address(&mut sub, 80, 0); // A comment can stand alone.
            assert_eq!(check(ptr), 0);
            address(&mut prop, 8, 0);
            assert_ne!(check(ptr), 0);
            address(&mut prop, 8, value.as_ptr() as usize);
            word(&mut sub, 8, FL_PREFIX | FL_SUBSTRING);
            assert_ne!(check(ptr), 0);
            word(&mut sub, 0, 4);
            word(&mut sub, 8, RELOP_EQ);
            assert_eq!(check(ptr), 0);
            word(&mut sub, 12, PT_LONG);
            assert_ne!(check(ptr), 0);
            word(&mut sub, 8, RELOP_RE + 1);
            assert_ne!(check(ptr), 0);
            word(&mut sub, 0, 6);
            word(&mut sub, 8, 1);
            assert_eq!(check(ptr), 0);
            word(&mut sub, 8, 2);
            assert_ne!(check(ptr), 0);
            word(root, 0, 9);
            word(root, 8, 0x0e12_000d);
            word(&mut sub, 0, 8);
            word(&mut sub, 8, 0);
            word(&mut sub, 16, 0);
            assert_eq!(check(ptr), 0);
            word(&mut sub, 16, 1);
            assert_ne!(check(ptr), 0);
            word(root, 0, 1);
            word(root, 8, u32::MAX);
            assert_ne!(check(ptr), 0);
            word(root, 0, 0xff);
            assert_ne!(check(ptr), 0);
        }
    }
}
