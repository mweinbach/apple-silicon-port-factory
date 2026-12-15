//! Client-owned GDI handle slots and user-mode region attributes.
//! Adapted from Wine 12.0-rc2 include/ntgdi.h, dlls/win32u/gdiobj.c
//! and dlls/gdi32/{metadc,metafile,objects}.c, Copyright 1993 Alexandre
//! Julliard, 1994 David W. Metcalfe and 1996 Niels de Carpentier.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! NtGdiCreateClientObj allocates classic metafile/recorder handles, and
//! real regions share the same 16-bit slot space under type 0x040000 with
//! lazy per-region guest RGNATTR backing on NtGdiGetEntry.

use super::{guest_buffer, objs, GdiRect, Obj, RegionData, NULLREGION, OBJ_METAFILE, SIMPLEREGION};
use crate::heap::ProcessView;
use crate::types::{err, BOOL, FALSE, TRUE};
use std::fmt;
use std::mem::size_of;
use std::ptr::addr_of_mut;
use std::sync::{Mutex, OnceLock};

const NTGDI_OBJ_DC: u32 = 0x010000;
const NTGDI_OBJ_REGION: u32 = 0x040000;
const NTGDI_OBJ_METAFILE: u32 = 0x260000;
const NTGDI_OBJ_ENHMETAFILE: u32 = 0x460000;
const NTGDI_OBJ_METADC: u32 = 0x660000;
const OBJ_METADC: u32 = 4;

const GDI_TYPE_REGION: u8 = 4;
const GDI_TYPE_CLIENT: u8 = 6;

const ATTR_CACHED: u32 = 0x01;
const ATTR_RGN_VALID: u32 = 0x10;
const ATTR_RGN_DIRTY: u32 = 0x20;

const SHARED_KINDS: [u32; 4] = [NTGDI_OBJ_DC, NTGDI_OBJ_REGION, NTGDI_OBJ_METAFILE, NTGDI_OBJ_METADC];

static INIT_COOKIE: OnceLock<u64> = OnceLock::new();

// Windows 11 26100.863 win32kbase!NtGdiInit2 (RVA 0x56020) returns the
// per-process nonzero cookie used to obfuscate shared user attribute pointers.
pub(crate) fn init_cookie() -> u64 {
    *INIT_COOKIE.get_or_init(|| {
        let mut bytes = [0u8; 8];
        unsafe {
            libc::arc4random_buf(bytes.as_mut_ptr().cast(), bytes.len());
        }
        let cookie = u64::from_ne_bytes(bytes);
        if cookie == 0 { 1 } else { cookie }
    })
}

// Windows 11 26100.863 win32kbase!GreEncodeUserModePointer (RVA 0x385a0):
// (ptr ^ cookie).rotate_right((cookie & 63) as u32), preserving null as 0.
fn encode_user_ptr(ptr: usize) -> u64 {
    if ptr == 0 {
        return 0;
    }
    let cookie = init_cookie();
    (ptr as u64 ^ cookie).rotate_right((cookie & 63) as u32)
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RgnAttr {
    flags: u32,
    complexity: u32,
    rect: GdiRect,
}
const _: () = assert!(size_of::<RgnAttr>() == 24);

#[inline]
fn valid_rgn_coord(v: i32) -> bool {
    // Matches win32kbase 0x1ef2c: 28-bit signed coordinate [-0x0800_0000, 0x07ff_ffff].
    let hi = (v as u32) & 0xf800_0000;
    hi == 0 || hi == 0xf800_0000
}

#[inline]
fn valid_rgn_rect(r: &GdiRect) -> bool {
    valid_rgn_coord(r.left)
        && valid_rgn_coord(r.top)
        && valid_rgn_coord(r.right)
        && valid_rgn_coord(r.bottom)
}

pub(super) struct RegionObj {
    data: RegionData,
    attr: Option<ProcessView>,
}

impl fmt::Debug for RegionObj {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegionObj")
            .field("data", &self.data)
            .field("attr", &self.attr.as_ref().map(|v| v.as_ptr() as usize))
            .finish()
    }
}

impl RegionObj {
    pub(super) fn new(data: RegionData) -> Self {
        Self { data, attr: None }
    }

    fn ensure_attr(&mut self) -> Option<usize> {
        if let Some(ref view) = self.attr {
            let ptr = view.as_ptr().cast::<RgnAttr>();
            return guest_buffer(ptr, 1, false).then_some(ptr as usize);
        }
        let view = ProcessView::new(size_of::<RgnAttr>())?;
        let ptr = view.as_ptr().cast::<RgnAttr>();
        if !guest_buffer(ptr, 1, true) {
            return None;
        }
        let attr = RgnAttr {
            flags: ATTR_RGN_VALID,
            complexity: self.data.complexity() as u32,
            rect: self.data.extents,
        };
        unsafe { ptr.write_unaligned(attr) };
        self.attr = Some(view);
        Some(ptr as usize)
    }

    /// Consume pending user-mode RGNATTR dirty edits per win32kbase
    /// `RGNOBJAPI::RGNOBJAPI` (RVA 0x1eeed).
    pub(super) fn sync_from_guest(&mut self) -> bool {
        let Some(ref view) = self.attr else {
            return true;
        };
        let ptr = view.as_ptr().cast::<RgnAttr>();
        if !guest_buffer(ptr, 1, false) {
            return false;
        }
        let attr = unsafe { ptr.read_unaligned() };
        if (attr.flags & (ATTR_RGN_VALID | ATTR_CACHED)) != ATTR_RGN_VALID {
            return false;
        }
        if (attr.flags & ATTR_RGN_DIRTY) == 0 {
            return true;
        }
        let next = match attr.complexity as i32 {
            NULLREGION => RegionData::empty(),
            SIMPLEREGION => {
                if !valid_rgn_rect(&attr.rect) {
                    return false;
                }
                RegionData::from_rect(
                    attr.rect.left,
                    attr.rect.top,
                    attr.rect.right,
                    attr.rect.bottom,
                )
            }
            _ => return true,
        };
        let flags_ptr = ptr.cast::<u32>();
        if !guest_buffer(flags_ptr, 1, true) {
            return false;
        }
        self.data = next;
        unsafe { flags_ptr.write_unaligned(attr.flags & !ATTR_RGN_DIRTY) };
        true
    }

    /// Mirror kernel region state back to user-mode RGNATTR per win32kbase
    /// `RGNOBJ::UpdateUserRgn` (RVA 0x1ffa0).
    fn sync_to_guest(&self) {
        let Some(ref view) = self.attr else {
            return;
        };
        let ptr = view.as_ptr().cast::<RgnAttr>();
        if !guest_buffer(ptr, 1, false) {
            return;
        }
        let flags = unsafe { ptr.cast::<u32>().read_unaligned() };
        if (flags & ATTR_RGN_VALID) == 0 {
            return;
        }
        if !guest_buffer(ptr, 1, true) {
            return;
        }
        unsafe {
            addr_of_mut!((*ptr).complexity).write_unaligned(self.data.complexity() as u32);
            addr_of_mut!((*ptr).rect).write_unaligned(self.data.extents);
        }
    }

    pub(super) fn read(&mut self) -> Option<&RegionData> {
        self.sync_from_guest().then_some(&self.data)
    }

    /// Borrow region data immediately after `sync_from_guest()` succeeded.
    pub(super) fn synced_data(&self) -> &RegionData {
        &self.data
    }

    pub(super) fn replace(&mut self, next: RegionData) -> Option<i32> {
        if !self.sync_from_guest() {
            return None;
        }
        self.data = next;
        self.sync_to_guest();
        Some(self.data.complexity())
    }

    pub(super) fn mutate<R>(&mut self, f: impl FnOnce(&mut RegionData) -> Option<R>) -> Option<R> {
        if !self.sync_from_guest() {
            return None;
        }
        let out = f(&mut self.data)?;
        self.sync_to_guest();
        Some(out)
    }

    pub(super) fn into_data(self) -> RegionData {
        self.data
    }
}

// Reserve generations 1 and 2 for shared GDI slots. The normal stock objects,
// window DCs and monotonic GDI allocator occupy different handle ranges.
// Keep the type in bits 16..22 and the slot in bits 0..15. The object table
// serializes allocation and deletion, including the scan on slot wrap.
const SLOTS: usize = u16::MAX as usize;
struct ClientSlots {
    cursor: usize,
    // Only successful allocations advance a slot's generation. A failed
    // search through a full table must not reactivate a stale handle.
    generations: [u64; (SLOTS + 1) / 64],
}

impl ClientSlots {
    const fn new() -> Self {
        Self {
            cursor: 0,
            generations: [0; (SLOTS + 1) / 64],
        }
    }

    fn allocate(&mut self, kind: u32, occupied: impl Fn(usize) -> bool) -> Option<usize> {
        for _ in 0..SLOTS {
            self.cursor = self.cursor % SLOTS + 1;
            let slot = self.cursor;
            if occupied(slot) {
                continue;
            }
            let word = &mut self.generations[slot / 64];
            let bit = 1u64 << (slot % 64);
            let generation = if *word & bit == 0 { 1 } else { 2 };
            *word ^= bit;
            return Some((generation << 24) | kind as usize | slot);
        }
        None
    }
}

// Always acquired after the GDI table lock and released before its mutation.
static CLIENT_SLOTS: Mutex<ClientSlots> = Mutex::new(ClientSlots::new());

pub(crate) fn create_client_object(kind: u32) -> usize {
    let object_type = match kind {
        NTGDI_OBJ_METAFILE => OBJ_METAFILE,
        NTGDI_OBJ_METADC => OBJ_METADC,
        NTGDI_OBJ_ENHMETAFILE => {
            log::warn!("NtGdiCreateClientObj: enhanced metafile client handles are unavailable");
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return 0;
        }
        _ => {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return 0;
        }
    };
    insert_client(kind, Obj::Client(object_type))
}

pub(super) fn insert_metafile(bits: std::sync::Arc<[u8]>) -> usize {
    insert_client(NTGDI_OBJ_METAFILE, Obj::MetaFile(bits))
}

pub(super) fn insert_region(rgn: RegionData) -> usize {
    insert_client(NTGDI_OBJ_REGION, Obj::Region(RegionObj::new(rgn)))
}

fn reserve_slot(table: &mut super::HashMap<usize, Obj>, kind: u32) -> Option<usize> {
    table.try_reserve(1).ok()?;
    CLIENT_SLOTS.lock().unwrap().allocate(kind, |slot| {
        SHARED_KINDS.iter().any(|&ty| {
            let index = ty as usize | slot;
            table.contains_key(&(0x0100_0000 | index)) || table.contains_key(&(0x0200_0000 | index))
        })
    })
}

pub(super) fn insert_compatible_dc(table: &mut super::HashMap<usize, Obj>, dc: super::DcData) -> usize {
    let Some(handle) = reserve_slot(table, NTGDI_OBJ_DC) else {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    };
    table.insert(handle, Obj::Dc(dc));
    handle
}

fn insert_client(kind: u32, object: Obj) -> usize {
    let mut table = objs().lock().unwrap();
    let Some(handle) = reserve_slot(&mut table, kind) else {
        drop(table);
        drop(object);
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    };
    table.insert(handle, object);
    handle
}

// AMD64 26100.863 win32kfull!bPrepareDCForXfer (0x119fb8) stores a DWORD
// at DC+0x830. It compares against the aligned owner and does not open a
// process. The number is metadata only, never authority to use another DC.
// HmgMarkXferable/UnXferable (win32kbase 0x18b2b0/0x1877a0) publish bit
// 0x20 in _ENTRY+15. Keep both changes under the object table lock.
pub(crate) fn set_dc_transfer(handle: usize, target: Option<u32>) -> BOOL {
    if !matches!(handle >> 16, 0x0101 | 0x0201)
        || target == Some(std::process::id() & !3)
    {
        return FALSE;
    }
    let mut table = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = table.get_mut(&handle) else {
        return FALSE;
    };
    dc.transfer_target = target;
    TRUE
}

// Windows 11 26100.863 win32kfull!NtGdiCreateClientObj (0x230640) passes
// type 6 to win32kbase!HmgInsertObjectInternal (0x2c670), then adds the
// alternate type bits with HmgModifyHandleType. Regions use type 4 with a
// lazy guest RGNATTR encoded through GreEncodeUserModePointer (0x385a0).
// The public _ENTRY contains an index, never a kernel object pointer.
#[repr(C)]
pub(crate) struct ClientEntry {
    index: u64,
    owner: u32,
    unique: u16,
    object_type: u8,
    flags: u8,
    user: u64,
}
const _: () = assert!(size_of::<ClientEntry>() == 24);

pub(crate) fn client_entry(index: u32) -> Option<ClientEntry> {
    // GetEntryFromIndex (0x59b03) strips the generation for tables with
    // at most 65536 slots. The caller compares FullUnique to its handle.
    let slot = index & 0xffff;
    if slot == 0 {
        return None;
    }
    let mut table = objs().lock().unwrap();
    for generation in 1..=2 {
        let full_index = slot | (generation << 16);
        for kind in SHARED_KINDS {
            let handle = (generation << 24) | kind | slot;
            match table.get_mut(&(handle as usize)) {
                Some(Obj::Dc(dc)) => {
                    return Some(ClientEntry {
                        index: 0xff00_0000_0000_0000 | u64::from(full_index),
                        owner: std::process::id() & !3,
                        unique: (handle >> 16) as u16,
                        object_type: 1,
                        flags: if dc.transfer_target.is_some() { 0x20 } else { 0 },
                        user: 0,
                    });
                }
                Some(Obj::Region(region)) => {
                    let attr_ptr = region.ensure_attr()?;
                    return Some(ClientEntry {
                        index: 0xff00_0000_0000_0000 | u64::from(full_index),
                        owner: unsafe { crate::kernel32::process::GetCurrentProcessId() } & !3,
                        unique: (handle >> 16) as u16,
                        object_type: GDI_TYPE_REGION,
                        flags: 0,
                        user: encode_user_ptr(attr_ptr),
                    });
                }
                Some(Obj::Client(_) | Obj::MetaFile(_)) => {
                    return Some(ClientEntry {
                        index: 0xff00_0000_0000_0000 | u64::from(full_index),
                        owner: unsafe { crate::kernel32::process::GetCurrentProcessId() } & !3,
                        unique: (handle >> 16) as u16,
                        object_type: GDI_TYPE_CLIENT,
                        flags: 0,
                        user: 0,
                    });
                }
                _ => {}
            }
        }
    }
    None
}

pub(crate) fn delete_client_object(handle: usize) -> BOOL {
    let mut table = objs().lock().unwrap();
    if !matches!(table.get(&handle), Some(Obj::Client(_) | Obj::MetaFile(_))) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let obj = table.remove(&handle);
    drop(table);
    drop(obj);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::gdi32::{
        replace_region, snapshot_region, take_region, CombineRgn, CreateCompatibleDC,
        CreateRectRgn, DeleteDC, DeleteObject, EqualRgn, GetClipRgn, GetRegionData, GetRgnBox,
        OffsetRgn, PtInRegion, RectInRegion, SelectClipRgn, SelectObject, SetRectRgn,
        COMPLEXREGION, RGN_ERROR, RGN_OR,
    };

    fn decode_user_ptr(encoded: u64) -> usize {
        if encoded == 0 {
            return 0;
        }
        let cookie = init_cookie();
        (encoded.rotate_left((cookie & 63) as u32) ^ cookie) as usize
    }

    #[test]
    fn init_cookie_is_nonzero_stable_and_encodes_pointers() {
        let cookie = init_cookie();
        assert_ne!(cookie, 0);
        assert_eq!(init_cookie(), cookie);
        assert_eq!(encode_user_ptr(0), 0);
        for sample in [0x10usize, 0x0000_7ff8_1234_5678, 0x0000_0001_0000_0040] {
            let encoded = encode_user_ptr(sample);
            assert_eq!(
                encoded,
                (sample as u64 ^ cookie).rotate_right((cookie & 63) as u32)
            );
            assert_eq!(decode_user_ptr(encoded), sample);
        }
    }

    #[test]
    fn compatible_dc_transfer_is_bound_to_one_handle_generation() {
        unsafe {
            let h = CreateCompatibleDC(0);
            let slot = (h & SLOTS) as u32;
            let owner = std::process::id() & !3;
            let other = owner.wrapping_add(4);
            assert_eq!(client_entry(slot).unwrap().flags, 0);
            assert_eq!(set_dc_transfer(h, Some(other)), TRUE);
            assert_eq!(set_dc_transfer(h, Some(owner)), FALSE);
            assert_eq!(set_dc_transfer(h ^ 0x0300_0000, None), FALSE);
            assert_eq!(client_entry(slot).unwrap().flags, 0x20);
            assert_eq!(set_dc_transfer(h, None), TRUE);
            assert_eq!(client_entry(slot).unwrap().flags, 0);
            assert_eq!(DeleteDC(h), TRUE);
            assert_eq!(set_dc_transfer(h, Some(other)), FALSE);
            assert!(client_entry(slot).is_none());
        }
    }

    #[test]
    fn client_entry_reflects_allocation_and_deletion() {
        for kind in [NTGDI_OBJ_METAFILE, NTGDI_OBJ_METADC] {
            let h = create_client_object(kind);
            assert_ne!(h, 0);
            let slot = h as u32 & 0xffff;
            let index = slot | ((h as u32 >> 8) & 0xff0000);
            let entry = client_entry(index).unwrap();
            assert_eq!(entry.index, u64::from(index) | (0xff << 56));
            assert_eq!(entry.unique, (h >> 16) as u16);
            assert_eq!(entry.unique, client_entry(slot).unwrap().unique);
            assert_eq!(entry.owner, std::process::id() & !3);
            assert_eq!((entry.object_type, entry.flags, entry.user), (6, 0, 0));
            assert_eq!(client_entry(index ^ 0x30000).unwrap().unique, entry.unique);
            assert_eq!(delete_client_object(h), TRUE);
            assert!(client_entry(index).is_none());
        }
    }

    #[test]
    fn client_slot_generation_only_advances_on_successful_reuse() {
        let mut slots = ClientSlots::new();
        let first = slots.allocate(NTGDI_OBJ_METADC, |_| false).unwrap();
        assert_eq!(slots.allocate(NTGDI_OBJ_METADC, |_| true), None);
        let next = slots
            .allocate(NTGDI_OBJ_METADC, |slot| slot != (first & SLOTS))
            .unwrap();
        assert_ne!(next, first);
        assert_eq!(next & 0x00ff_ffff, first & 0x00ff_ffff);
    }

    #[test]
    fn region_entry_is_lazy_typed_encoded_and_synced_on_mutations() {
        unsafe {
            let mf = create_client_object(NTGDI_OBJ_METAFILE);
            let h = CreateRectRgn(10, 20, 30, 40);
            assert_ne!(mf, 0);
            assert_ne!(h, 0);
            assert_eq!(h & 0x00ff_0000, NTGDI_OBJ_REGION as usize);
            assert_ne!(mf & 0xffff, h & 0xffff);
            assert_eq!(delete_client_object(h), FALSE);

            // Backing RGNATTR is lazy until client_entry is queried.
            {
                let table = objs().lock().unwrap();
                let Some(Obj::Region(r)) = table.get(&h) else {
                    panic!("expected live region");
                };
                assert!(r.attr.is_none());
            }

            // Mutations before query update kernel state without allocating RGNATTR.
            assert_eq!(SetRectRgn(h, 2, 4, 8, 12), TRUE);
            {
                let table = objs().lock().unwrap();
                let Some(Obj::Region(r)) = table.get(&h) else {
                    panic!("expected live region");
                };
                assert!(r.attr.is_none());
            }

            let slot = h as u32 & 0xffff;
            let index = slot | ((h as u32 >> 8) & 0xff0000);
            let entry = client_entry(index).unwrap();
            assert_eq!(entry.index, u64::from(index) | (0xff << 56));
            assert_eq!(entry.unique, (h >> 16) as u16);
            assert_eq!(entry.unique, client_entry(slot).unwrap().unique);
            assert_eq!(entry.owner, std::process::id() & !3);
            assert_eq!(entry.object_type, 4);
            assert_eq!(entry.flags, 0);
            assert_ne!(entry.user, 0);
            assert_eq!(client_entry(index ^ 0x30000).unwrap().user, entry.user);

            let attr_ptr = decode_user_ptr(entry.user) as *mut RgnAttr;
            assert_ne!(attr_ptr as usize, 0);
            let initial = attr_ptr.read_unaligned();
            assert_eq!(
                initial,
                RgnAttr {
                    flags: ATTR_RGN_VALID,
                    complexity: SIMPLEREGION as u32,
                    rect: GdiRect { left: 2, top: 4, right: 8, bottom: 12 },
                }
            );

            // OffsetRgn syncs back to RGNATTR.
            assert_eq!(OffsetRgn(h, 3, -1), SIMPLEREGION);
            assert_eq!(
                attr_ptr.read_unaligned(),
                RgnAttr {
                    flags: ATTR_RGN_VALID,
                    complexity: SIMPLEREGION as u32,
                    rect: GdiRect { left: 5, top: 3, right: 11, bottom: 11 },
                }
            );

            // SetRectRgn to empty syncs NULLREGION and zeroed rect.
            assert_eq!(SetRectRgn(h, 5, 5, 5, 5), TRUE);
            assert_eq!(
                attr_ptr.read_unaligned(),
                RgnAttr {
                    flags: ATTR_RGN_VALID,
                    complexity: NULLREGION as u32,
                    rect: GdiRect::default(),
                }
            );

            // CombineRgn producing COMPLEXREGION syncs complexity=3 and bounding box.
            let a = CreateRectRgn(1, 2, 4, 5);
            let b = CreateRectRgn(10, 2, 14, 9);
            assert_eq!(CombineRgn(h, a, b, RGN_OR), COMPLEXREGION);
            assert_eq!(
                attr_ptr.read_unaligned(),
                RgnAttr {
                    flags: ATTR_RGN_VALID,
                    complexity: COMPLEXREGION as u32,
                    rect: GdiRect { left: 1, top: 2, right: 14, bottom: 9 },
                }
            );

            // replace_region and GetClipRgn sync back to RGNATTR.
            assert_eq!(
                replace_region(h, RegionData::from_rect(1, 1, 9, 9)),
                SIMPLEREGION
            );
            assert_eq!(
                attr_ptr.read_unaligned().rect,
                GdiRect { left: 1, top: 1, right: 9, bottom: 9 }
            );

            let dc = CreateCompatibleDC(0);
            let clip = CreateRectRgn(3, 4, 15, 25);
            assert_eq!(SelectClipRgn(dc, clip), SIMPLEREGION);
            assert_eq!(GetClipRgn(dc, h), 1);
            assert_eq!(
                attr_ptr.read_unaligned(),
                RgnAttr {
                    flags: ATTR_RGN_VALID,
                    complexity: SIMPLEREGION as u32,
                    rect: GdiRect { left: 3, top: 4, right: 15, bottom: 25 },
                }
            );

            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(DeleteObject(clip), TRUE);
            assert_eq!(DeleteObject(a), TRUE);
            assert_eq!(DeleteObject(b), TRUE);
            assert_eq!(DeleteObject(h), TRUE);
            assert!(client_entry(index).is_none());
            assert_eq!(delete_client_object(mf), TRUE);
        }
    }

    #[test]
    fn region_dirty_edits_are_consumed_and_validated() {
        unsafe {
            let h = CreateRectRgn(0, 0, 10, 10);
            let other = CreateRectRgn(100, 200, 150, 260);
            let dst = CreateRectRgn(0, 0, 1, 1);
            let slot = h as u32 & 0xffff;
            let entry = client_entry(slot).unwrap();
            let attr_ptr = decode_user_ptr(entry.user) as *mut RgnAttr;

            // Dirty SIMPLEREGION edit is consumed by GetRgnBox and clears bit 0x20.
            attr_ptr.write_unaligned(RgnAttr {
                flags: ATTR_RGN_VALID | ATTR_RGN_DIRTY,
                complexity: SIMPLEREGION as u32,
                rect: GdiRect { left: 100, top: 200, right: 150, bottom: 260 },
            });
            let mut rc = GdiRect::default();
            assert_eq!(GetRgnBox(h, &mut rc), SIMPLEREGION);
            assert_eq!(rc, GdiRect { left: 100, top: 200, right: 150, bottom: 260 });
            assert_eq!(attr_ptr.read_unaligned().flags, ATTR_RGN_VALID);
            assert_eq!(EqualRgn(h, other), TRUE);

            // Dirty SIMPLEREGION edit is consumed by PtInRegion / RectInRegion / GetRegionData / CombineRgn / SelectObject.
            attr_ptr.write_unaligned(RgnAttr {
                flags: ATTR_RGN_VALID | ATTR_RGN_DIRTY,
                complexity: SIMPLEREGION as u32,
                rect: GdiRect { left: 20, top: 30, right: 40, bottom: 50 },
            });
            assert_eq!(PtInRegion(h, 25, 35), TRUE);
            assert_eq!(PtInRegion(h, 5, 5), FALSE);
            assert_eq!(attr_ptr.read_unaligned().flags, ATTR_RGN_VALID);

            attr_ptr.write_unaligned(RgnAttr {
                flags: ATTR_RGN_VALID | ATTR_RGN_DIRTY,
                complexity: SIMPLEREGION as u32,
                rect: GdiRect { left: 50, top: 60, right: 70, bottom: 80 },
            });
            assert_eq!(
                RectInRegion(h, &GdiRect { left: 55, top: 65, right: 60, bottom: 70 }),
                TRUE
            );
            assert_eq!(GetRegionData(h, 0, std::ptr::null_mut()), 48);

            attr_ptr.write_unaligned(RgnAttr {
                flags: ATTR_RGN_VALID | ATTR_RGN_DIRTY,
                complexity: SIMPLEREGION as u32,
                rect: GdiRect { left: 1, top: 2, right: 5, bottom: 6 },
            });
            assert_eq!(CombineRgn(dst, h, h, RGN_OR), SIMPLEREGION);
            assert_eq!(GetRgnBox(dst, &mut rc), SIMPLEREGION);
            assert_eq!(rc, GdiRect { left: 1, top: 2, right: 5, bottom: 6 });

            let dc = CreateCompatibleDC(0);
            attr_ptr.write_unaligned(RgnAttr {
                flags: ATTR_RGN_VALID | ATTR_RGN_DIRTY,
                complexity: SIMPLEREGION as u32,
                rect: GdiRect { left: 7, top: 8, right: 17, bottom: 18 },
            });
            assert_eq!(SelectObject(dc, h), SIMPLEREGION as usize);
            assert_eq!(GetClipRgn(dc, dst), 1);
            assert_eq!(GetRgnBox(dst, &mut rc), SIMPLEREGION);
            assert_eq!(rc, GdiRect { left: 7, top: 8, right: 17, bottom: 18 });
            assert_eq!(DeleteDC(dc), TRUE);

            // Dirty NULLREGION edit empties the region even with unvalidated rect fields.
            attr_ptr.write_unaligned(RgnAttr {
                flags: ATTR_RGN_VALID | ATTR_RGN_DIRTY,
                complexity: NULLREGION as u32,
                rect: GdiRect { left: i32::MAX, top: i32::MIN, right: 99, bottom: 99 },
            });
            assert_eq!(GetRgnBox(h, &mut rc), NULLREGION);
            assert_eq!(rc, GdiRect::default());
            assert_eq!(attr_ptr.read_unaligned().flags, ATTR_RGN_VALID);

            // Dirty COMPLEXREGION edit is ignored without clearing bit 0x20.
            assert_eq!(SetRectRgn(h, 2, 3, 8, 9), TRUE);
            attr_ptr.write_unaligned(RgnAttr {
                flags: ATTR_RGN_VALID | ATTR_RGN_DIRTY,
                complexity: COMPLEXREGION as u32,
                rect: GdiRect { left: 90, top: 90, right: 95, bottom: 95 },
            });
            assert_eq!(GetRgnBox(h, &mut rc), SIMPLEREGION);
            assert_eq!(rc, GdiRect { left: 2, top: 3, right: 8, bottom: 9 });
            assert_eq!(attr_ptr.read_unaligned().flags, ATTR_RGN_VALID | ATTR_RGN_DIRTY);

            // Out-of-28-bit dirty simple coords fail validation without mutating kernel state.
            attr_ptr.write_unaligned(RgnAttr {
                flags: ATTR_RGN_VALID | ATTR_RGN_DIRTY,
                complexity: SIMPLEREGION as u32,
                rect: GdiRect { left: 0x0800_0000, top: 0, right: 10, bottom: 10 },
            });
            assert_eq!(GetRgnBox(h, &mut rc), RGN_ERROR);
            assert_eq!(attr_ptr.read_unaligned().flags, ATTR_RGN_VALID | ATTR_RGN_DIRTY);

            // ATTR_CACHED (0x01) or missing ATTR_RGN_VALID (0x10) rejects API operations,
            // while DeleteObject still retires the handle cleanly.
            for bad_flags in [ATTR_RGN_VALID | ATTR_RGN_DIRTY | ATTR_CACHED, ATTR_RGN_DIRTY] {
                attr_ptr.write_unaligned(RgnAttr {
                    flags: bad_flags,
                    complexity: SIMPLEREGION as u32,
                    rect: GdiRect { left: 40, top: 40, right: 50, bottom: 50 },
                });
                assert_eq!(GetRgnBox(h, &mut rc), RGN_ERROR);
                assert_eq!(PtInRegion(h, 45, 45), FALSE);
                assert!(snapshot_region(h).is_none());
            }

            // Kernel state remained intact and DeleteObject still succeeds even with bad flags.
            attr_ptr.write_unaligned(RgnAttr {
                flags: ATTR_RGN_VALID,
                complexity: SIMPLEREGION as u32,
                rect: GdiRect { left: 99, top: 99, right: 100, bottom: 100 },
            });
            assert_eq!(GetRgnBox(h, &mut rc), SIMPLEREGION);
            assert_eq!(rc, GdiRect { left: 2, top: 3, right: 8, bottom: 9 });
            attr_ptr.write_unaligned(RgnAttr {
                flags: ATTR_RGN_VALID | ATTR_CACHED,
                complexity: SIMPLEREGION as u32,
                rect: GdiRect::default(),
            });
            assert_eq!(DeleteObject(h), TRUE);
            assert!(client_entry(slot).is_none());
            assert_eq!(DeleteObject(other), TRUE);
            assert_eq!(DeleteObject(dst), TRUE);
        }
    }

    #[test]
    fn region_transfer_consumes_dirty_edit_and_retires_entry() {
        unsafe {
            let h = CreateRectRgn(0, 0, 5, 5);
            let slot = h as u32 & 0xffff;
            let entry = client_entry(slot).unwrap();
            let attr_ptr = decode_user_ptr(entry.user) as *mut RgnAttr;
            attr_ptr.write_unaligned(RgnAttr {
                flags: ATTR_RGN_VALID | ATTR_RGN_DIRTY,
                complexity: SIMPLEREGION as u32,
                rect: GdiRect { left: 20, top: 30, right: 40, bottom: 50 },
            });
            let transferred = take_region(h).unwrap();
            assert_eq!(
                transferred.extents,
                GdiRect { left: 20, top: 30, right: 40, bottom: 50 }
            );
            assert!(client_entry(slot).is_none());
            assert_eq!(DeleteObject(h), FALSE);
        }
    }
}
