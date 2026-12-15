//! Bounded Win11 26100.863 / 28000.1516 read-only desktop-heap
//! projection for `win32u!NtUserMapDesktopObject` (`0x1c01ef700`) and
//! `win32u!NtUserDWP_GetEnabledPopupOffset` (`0x1c020c240`), plus the shared
//! retail `DWP_GetEnabledPopup` (`0x1c020c2d4`) traversal used by
//! `GetWindow(GW_ENABLEDPOPUP)` and `InternalGetWindow(GW_ENABLEDPOPUP)`.
//!
//! # Security and lifetime invariants
//! - Bounded private `GuestReservation` (`512 KiB`, `MAX_SLOTS = 1023`, 512-byte
//!   slots aligned inside `16 KiB` host-page chunks so no slot crosses a Win32
//!   or Apple Silicon host page boundary).
//! - Committed pages remain `PAGE_READONLY` at rest and are never marked
//!   executable (preserving ARM64 W^X).
//! - Private trusted Rust state (`ProjectionRegion`) is the sole source of
//!   truth. Host pointers are never written into guest memory and links are
//!   never read back or trusted from guest memory.
//! - Slot addresses are allocated monotonically (`offset >= 0x200`) and never
//!   rebound to a newer `HWND` after destruction or disqualification.
//! - Every lookup and flush validates the `GuestReservation` generation and
//!   read-only protection; external `VirtualFree` or `VirtualProtect` tampering
//!   invalidates the region cleanly without writing to freed or reused VAs.

use super::*;
use crate::kernel32::memory::{self, GuestReservation};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

mod common573;
pub(in crate::user32) use common573::{project_class, retire_class, unload_unused};
pub(super) use common573::{set_class_field, sync_class_extra};

/// Verified size of the Win11 26100 / 28000 user-mapped `tagWND` client record.
pub(crate) const TAGWND_SIZE: usize = 0x150;
/// 512-byte slot stride (>= `TAGWND_SIZE`) so every slot lies strictly within
/// a single 4 KiB Win32 page and a single 16 KiB ARM64 host page.
const SLOT_STRIDE: usize = 0x200;
/// Commit/protect chunk size matching the largest host page (16 KiB on arm64).
const CHUNK_SIZE: usize = 0x4000;
/// Bounded reservation size: 512 KiB (8 x 64 KiB, 32 x 16 KiB host pages).
/// Slot 0 is reserved for desktop information, never used as a window offset.
const HEAP_SIZE: usize = 512 * 1024;
const DESKTOP_INFO: usize = 0x80;
/// Maximum monotonic slots (`1..=1023`). Published slots are never rebound.
const MAX_SLOTS: usize = (HEAP_SIZE / SLOT_STRIDE) - 1;

const _: () = assert!(TAGWND_SIZE <= SLOT_STRIDE);
const _: () = assert!(CHUNK_SIZE % SLOT_STRIDE == 0);
const _: () = assert!(HEAP_SIZE % CHUNK_SIZE == 0);
const _: () = assert!(HEAP_SIZE % 0x10000 == 0);
const _: () = assert!(MAX_SLOTS == 1023);

// Verified Win11 26100.712 / 28000.1516 `tagWND` user-view field offsets.
const OFF_HEAD_H: usize = 0x00;
const OFF_PSELF: usize = 0x08;
const OFF_STATE: usize = 0x10;
const OFF_EXSTYLE: usize = 0x18;
const OFF_STYLE: usize = 0x1c;
const OFF_HMODULE: usize = 0x20;
const OFF_FNID: usize = 0x2a;
const OFF_SPWND_PARENT: usize = 0x30;
const OFF_SPWND_CHILD: usize = 0x38;
const OFF_SPWND_OWNER: usize = 0x40;
const OFF_SPWND_NEXT: usize = 0x48;
const OFF_SPWND_PREV: usize = 0x50;
const OFF_RC_WINDOW: usize = 0x58;
const OFF_RC_CLIENT: usize = 0x68;
const OFF_CORE_FLAGS: usize = 0xe9;
const OFF_ZBID: usize = 0xec;

// Verified `tagWND` bit encodings.
const STATE_WS_ACTIVECAPTION: u32 = 0x0000_0040; // +0x10 & 0x40
const STATE_WFANSIPROC: u32 = 0x0008_0000; // +0x12 & 0x08
const FNID_DELETED_BIT: u16 = 0x8000; // IsWindow rejects *(i16*)(pwnd + 0x2a) < 0
const CORE_FLAG_MEMBER: u8 = 0x02; // +0xe9 bit 1 (USER32 26100.712 #2572)

static PROJECTION_ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WindowSnapshot {
    hwnd: usize,
    class_atom: ATOM,
    class_key: usize,
    class_style: u32,
    style: u32,
    exstyle: u32,
    owner: usize,
    parent: usize,
    instance: usize,
    rect: RECT,
    client: RECT,
    visible: bool,
    enabled: bool,
    topmost: bool,
    message_only: bool,
    destroying: bool,
    nc_activated: bool,
    core_member: bool,
    is_ansi_proc: bool,
    window_band: u32,
}

struct ProjectedSlot {
    offset: usize,
    live: bool,
    snapshot: WindowSnapshot,
    owner_offset: usize,
    next_offset: usize,
    prev_offset: usize,
    menu_offset: usize,
    mirror: [u8; SLOT_STRIDE],
}

struct ProjectionRegion {
    owner: GuestReservation,
    committed_len: usize,
    next_slot: usize,
    invalidated: bool,
    slots: Vec<ProjectedSlot>,
    by_hwnd: HashMap<usize, usize>,
    classes: HashMap<ATOM, common573::CommonClass>,
}

struct ProjectionState {
    region: Option<ProjectionRegion>,
}

static PROJECTION: Mutex<ProjectionState> = Mutex::new(ProjectionState { region: None });

#[inline]
pub(super) fn is_active() -> bool {
    PROJECTION_ACTIVE.load(Ordering::Acquire)
}

fn snapshot_from_window(w: &Window, d: &WinData) -> WindowSnapshot {
    WindowSnapshot {
        hwnd: w.hwnd,
        class_atom: w.class.atom,
        class_key: Arc::as_ptr(&w.class) as usize,
        class_style: w.class.style.load(Ordering::Acquire),
        style: d.style,
        exstyle: d.exstyle,
        owner: d.owner,
        parent: d.parent,
        instance: d.instance,
        rect: d.rect,
        client: d.client,
        visible: d.visible,
        enabled: d.enabled,
        topmost: d.topmost,
        message_only: d.message_only,
        destroying: d.destroying,
        nc_activated: d.nc_activated,
        core_member: d.core_member,
        is_ansi_proc: encoding::proc_is_ansi(w, d),
        window_band: d.window_band,
    }
}

fn is_eligible_fields(s: &WindowSnapshot) -> bool {
    s.hwnd != 0
        && s.hwnd != DESKTOP_HWND
        && s.hwnd != HWND_MESSAGE
        && !s.destroying
        && !s.message_only
        && (s.parent == 0 || s.parent == DESKTOP_HWND)
        && (s.style & ws::CHILD == 0)
}

fn put_u16(buf: &mut [u8; TAGWND_SIZE], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

fn put_u32(buf: &mut [u8; TAGWND_SIZE], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn put_i32(buf: &mut [u8; TAGWND_SIZE], off: usize, v: i32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn put_u64(buf: &mut [u8; TAGWND_SIZE], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

fn put_rect(buf: &mut [u8; TAGWND_SIZE], off: usize, r: RECT) {
    put_i32(buf, off, r.left);
    put_i32(buf, off + 4, r.top);
    put_i32(buf, off + 8, r.right);
    put_i32(buf, off + 12, r.bottom);
}

fn encode_live(
    snap: &WindowSnapshot,
    self_offset: usize,
    owner_offset: usize,
    next_offset: usize,
    prev_offset: usize,
) -> [u8; TAGWND_SIZE] {
    let mut buf = [0u8; TAGWND_SIZE];
    let mut state = 0u32;
    if snap.nc_activated {
        state |= STATE_WS_ACTIVECAPTION;
    }
    if snap.is_ansi_proc {
        state |= STATE_WFANSIPROC;
    }
    let mut style = snap.style;
    if snap.visible {
        style |= ws::VISIBLE;
    } else {
        style &= !ws::VISIBLE;
    }
    if snap.enabled {
        style &= !ws::DISABLED;
    } else {
        style |= ws::DISABLED;
    }
    let mut exstyle = snap.exstyle;
    if snap.topmost {
        exstyle |= ws::EX_TOPMOST;
    } else {
        exstyle &= !ws::EX_TOPMOST;
    }

    put_u64(&mut buf, OFF_HEAD_H, snap.hwnd as u64);
    put_u64(&mut buf, OFF_PSELF, self_offset as u64);
    put_u32(&mut buf, OFF_STATE, state);
    put_u32(&mut buf, OFF_EXSTYLE, exstyle);
    put_u32(&mut buf, OFF_STYLE, style);
    put_u64(&mut buf, OFF_HMODULE, snap.instance as u64);
    put_u16(&mut buf, OFF_FNID, 0);
    put_u64(&mut buf, OFF_SPWND_PARENT, 0);
    put_u64(&mut buf, OFF_SPWND_CHILD, 0);
    put_u64(&mut buf, OFF_SPWND_OWNER, owner_offset as u64);
    put_u64(&mut buf, OFF_SPWND_NEXT, next_offset as u64);
    put_u64(&mut buf, OFF_SPWND_PREV, prev_offset as u64);
    put_rect(&mut buf, OFF_RC_WINDOW, snap.rect);
    put_rect(&mut buf, OFF_RC_CLIENT, snap.client);
    if snap.core_member {
        buf[OFF_CORE_FLAGS] = CORE_FLAG_MEMBER;
    }
    put_u32(&mut buf, OFF_ZBID, snap.window_band);
    buf
}

fn encode_tombstone(self_offset: usize) -> [u8; TAGWND_SIZE] {
    let mut buf = [0u8; TAGWND_SIZE];
    put_u64(&mut buf, OFF_HEAD_H, 0);
    put_u64(&mut buf, OFF_PSELF, self_offset as u64);
    put_u16(&mut buf, OFF_FNID, FNID_DELETED_BIT);
    buf
}

impl ProjectionRegion {
    fn new(desktop_id: u64) -> Option<Self> {
        let owner = unsafe { memory::reserve_guest_owned(HEAP_SIZE).ok()? };
        if owner.size() < HEAP_SIZE {
            let _ = unsafe { memory::release_guest_owned(owner) };
            return None;
        }
        if unsafe { owner.commit(0, CHUNK_SIZE) }.is_err() {
            let _ = unsafe { memory::release_guest_owned(owner) };
            return None;
        }
        let base = owner.base();
        if !unsafe { memory::protect_heap_ranges(&[(owner, base, CHUNK_SIZE)], true) }
            || !owner.publish_readonly(DESKTOP_INFO, &desktop_id.to_le_bytes())
        {
            let _ = unsafe { memory::release_guest_owned(owner) };
            return None;
        }
        Some(Self {
            owner,
            committed_len: CHUNK_SIZE,
            next_slot: 1,
            invalidated: false,
            slots: Vec::new(),
            by_hwnd: HashMap::new(),
            classes: HashMap::new(),
        })
    }

    fn ensure_committed(&mut self, offset: usize) -> bool {
        if self.invalidated {
            return false;
        }
        let Some(end) = offset.checked_add(SLOT_STRIDE) else {
            return false;
        };
        let Some(needed) = end.checked_next_multiple_of(CHUNK_SIZE) else {
            return false;
        };
        if needed > HEAP_SIZE {
            return false;
        }
        let base = self.owner.base();
        while self.committed_len < needed {
            let chunk_off = self.committed_len;
            if unsafe { self.owner.commit(chunk_off, CHUNK_SIZE) }.is_err() {
                self.invalidated = true;
                return false;
            }
            let chunk_addr = base + chunk_off;
            if !unsafe {
                memory::protect_heap_ranges(&[(self.owner, chunk_addr, CHUNK_SIZE)], true)
            } {
                self.invalidated = true;
                return false;
            }
            self.committed_len += CHUNK_SIZE;
        }
        true
    }

    fn alloc_slot(&mut self, snap: WindowSnapshot) -> Option<usize> {
        if self.invalidated || self.next_slot > MAX_SLOTS {
            return None;
        }
        let offset = self.next_slot.checked_mul(SLOT_STRIDE)?;
        if !self.ensure_committed(offset) {
            return None;
        }
        self.slots.try_reserve(1).ok()?;
        self.by_hwnd.try_reserve(1).ok()?;
        self.next_slot += 1;
        let idx = self.slots.len();
        self.slots.push(ProjectedSlot {
            offset,
            live: true,
            snapshot: snap,
            owner_offset: 0,
            next_offset: 0,
            prev_offset: 0,
            menu_offset: 0,
            mirror: [0; SLOT_STRIDE],
        });
        self.by_hwnd.insert(snap.hwnd, idx);
        Some(idx)
    }

    fn verify_slot_live(&mut self, slot_idx: usize) -> bool {
        if self.invalidated {
            return false;
        }
        let slot = &self.slots[slot_idx];
        if !slot.live {
            return false;
        }
        if !self.owner.matches_readonly(slot.offset, &slot.mirror) {
            self.invalidated = true;
            return false;
        }
        true
    }

    fn offset_of(&self, hwnd: usize) -> usize {
        self.by_hwnd.get(&hwnd).map_or(0, |&i| self.slots[i].offset)
    }

    // The projection lock is a leaf with respect to USER32. Never resolve
    // guest handles, lock another window or call guest code with it held.
    fn refresh(&mut self, idx: usize) -> bool {
        if self.invalidated {
            return false;
        }
        let owner = self.offset_of(self.slots[idx].snapshot.owner);
        let slot = &mut self.slots[idx];
        slot.owner_offset = owner;
        let mut image = [0; SLOT_STRIDE];
        let wnd = if slot.live {
            let mut wnd = encode_live(
                &slot.snapshot,
                slot.offset,
                owner,
                slot.next_offset,
                slot.prev_offset,
            );
            // xxxMNCanClose (user32 26100.712, 71ea2..71ef5) reads CS_NOCLOSE
            // from the class prefix and rebases the cached menu like offSelf.
            if let Some(class) = self.classes.get(&slot.snapshot.class_atom) {
                if class.registration.as_ptr() as usize != slot.snapshot.class_key {
                    self.invalidated = true;
                    return false;
                }
                put_u64(&mut wnd, 0x80, class.offset as u64);
            } else {
                put_u64(&mut wnd, 0x80, (slot.offset + TAGWND_SIZE) as u64);
                image[TAGWND_SIZE + 8..TAGWND_SIZE + 12]
                    .copy_from_slice(&slot.snapshot.class_style.to_le_bytes());
            }
            if slot.snapshot.style & ws::SYSMENU != 0 {
                put_u64(&mut wnd, 0xa0, slot.menu_offset as u64);
            }
            wnd
        } else {
            encode_tombstone(slot.offset)
        };
        image[..TAGWND_SIZE].copy_from_slice(&wnd);
        if image != slot.mirror {
            if !self.owner.publish_readonly(slot.offset, &image) {
                self.invalidated = true;
                return false;
            }
            slot.mirror = image;
        }
        !self.invalidated
    }

    fn retire(&mut self, idx: usize) {
        let slot = &mut self.slots[idx];
        self.by_hwnd.remove(&slot.snapshot.hwnd);
        slot.live = false;
        if slot.menu_offset != 0
            && !self
                .owner
                .publish_readonly(slot.menu_offset, &[0; MENU_PAGE])
        {
            self.invalidated = true;
        }
        let offset = slot.offset;
        self.refresh(idx);
        for i in 0..self.slots.len() {
            let other = &mut self.slots[i];
            if !other.live {
                continue;
            }
            if other.prev_offset == offset
                || other.next_offset == offset
                || other.owner_offset == offset
            {
                if other.prev_offset == offset {
                    other.prev_offset = 0;
                }
                if other.next_offset == offset {
                    other.next_offset = 0;
                }
                self.refresh(i);
            }
        }
    }

    fn order(&mut self, zorder: &[usize]) {
        for (pos, hwnd) in zorder.iter().enumerate() {
            let Some(&idx) = self.by_hwnd.get(hwnd) else {
                continue;
            };
            self.slots[idx].prev_offset =
                pos.checked_sub(1).map_or(0, |p| self.offset_of(zorder[p]));
            self.slots[idx].next_offset = zorder.get(pos + 1).map_or(0, |&n| self.offset_of(n));
            self.refresh(idx);
        }
    }
}

pub(super) fn set_class_style(class: &Arc<Class>, value: u32) -> u32 {
    let mut state = crate::thread::defer_lock(&PROJECTION);
    let old = class.style.swap(value, Ordering::AcqRel);
    if let Some(region) = &mut state.region {
        region.update_class(class, 8, &value.to_le_bytes());
        for idx in 0..region.slots.len() {
            let slot = &mut region.slots[idx];
            if slot.live && slot.snapshot.class_key == Arc::as_ptr(class) as usize {
                slot.snapshot.class_style = value;
                region.refresh(idx);
            }
        }
    }
    old
}

pub(in crate::user32) const MENU_PAGE: usize = 4096;

/// Called with the menu registry held. Only a live window can publish a
/// bar. Retired pages are zeroed and never assigned to a new HMENU.
pub(in crate::user32) fn publish_menu(
    hwnd: usize,
    previous: usize,
    image: impl FnOnce(usize) -> Option<[u8; MENU_PAGE]>,
) -> Option<usize> {
    let mut state = crate::thread::defer_lock(&PROJECTION);
    let region = state.region.as_mut()?;
    let &idx = region.by_hwnd.get(&hwnd)?;
    // A window that left the top-level list and returned has a new slot.
    // Its old menu page was retired with the previous window projection.
    let current = region.slots[idx].menu_offset;
    if (current != 0 && current != previous) || !region.verify_slot_live(idx) {
        return None;
    }
    let offset = if current == 0 {
        let at = (region.next_slot * SLOT_STRIDE).next_multiple_of(MENU_PAGE);
        if at + MENU_PAGE > HEAP_SIZE {
            return None;
        }
        at
    } else {
        current
    };
    let Some(bytes) = image(offset) else {
        if current != 0 {
            region.slots[idx].menu_offset = 0;
            region.refresh(idx);
            if !region.owner.publish_readonly(current, &[0; MENU_PAGE]) {
                region.invalidated = true;
            }
        }
        return None;
    };
    if current == 0 {
        if !region.ensure_committed(offset + MENU_PAGE - SLOT_STRIDE) {
            return None;
        }
        region.next_slot = (offset + MENU_PAGE) / SLOT_STRIDE;
    }
    if !region.owner.matches_readonly(offset, &bytes)
        && !region.owner.publish_readonly(offset, &bytes)
    {
        region.invalidated = true;
        return None;
    }
    region.slots[idx].menu_offset = offset;
    region.refresh(idx).then_some(offset)
}

/// Called under the table write lock only at actual Z-order mutations.
pub(super) fn sync_order(order: &[usize]) {
    if !is_active() {
        return;
    }
    let mut state = crate::thread::defer_lock(&PROJECTION);
    let Some(region) = state.region.as_mut() else {
        return;
    };
    if !region.invalidated {
        region.order(order);
    }
}

pub(super) fn retire_window(hwnd: usize) {
    if !is_active() {
        return;
    }
    let mut state = crate::thread::defer_lock(&PROJECTION);
    let Some(region) = state.region.as_mut() else {
        return;
    };
    if let Some(&idx) = region.by_hwnd.get(&hwnd) {
        region.retire(idx);
    }
}

pub(super) fn sync_window(w: &Window, data: &WinData) {
    let mut state = crate::thread::defer_lock(&PROJECTION);
    let Some(region) = state.region.as_mut() else {
        return;
    };
    if region.invalidated {
        return;
    }
    let Some(&idx) = region.by_hwnd.get(&w.hwnd) else {
        return;
    };
    let snap = snapshot_from_window(w, data);
    if !is_eligible_fields(&snap) {
        region.retire(idx);
    } else if region.slots[idx].snapshot != snap {
        region.slots[idx].snapshot = snap;
        region.refresh(idx);
    }
}

fn project_hwnd(hwnd: usize) -> Option<(usize, usize)> {
    use crate::user32::misc::station;
    let desktop_id = station::input_desktop_id()?;
    let teb = crate::teb::current();
    let t = table().read().unwrap();
    let target = t.map.get(&hwnd)?;
    if !station::on_callers_desktop(target.tid) || !t.zorder.contains(&hwnd) {
        return None;
    }
    // GWLP_HWNDPARENT, destruction and Z-order changes all require the
    // table write lock. Lock only one window at a time, owner first.
    let mut chain = vec![target];
    for _ in 0..64 {
        let next = chain.last()?.data().owner;
        if next == 0 || chain.iter().any(|w| w.hwnd == next) {
            break;
        }
        let Some(w) = t.map.get(&next) else { break };
        if !t.zorder.contains(&next) || !station::on_callers_desktop(w.tid) {
            break;
        }
        chain.push(w);
    }
    for w in chain.into_iter().rev() {
        let data = w.data();
        let extra = w.class.extra.lock().unwrap();
        let mut state = crate::thread::defer_lock(&PROJECTION);
        let snap = snapshot_from_window(w, &data);
        if !is_eligible_fields(&snap) {
            return None;
        }
        if state.region.is_none() {
            state.region = ProjectionRegion::new(desktop_id);
        }
        let region = state.region.as_mut()?;
        if region.invalidated {
            return None;
        }
        PROJECTION_ACTIVE.store(true, Ordering::Release);
        if common573::supports(&w.class, desktop_id) {
            region.class_offset(&w.class, &extra)?;
        }
        let idx = if let Some(&idx) = region.by_hwnd.get(&w.hwnd) {
            if !region.verify_slot_live(idx) {
                return None;
            }
            region.slots[idx].snapshot = snap;
            idx
        } else {
            region.alloc_slot(snap)?
        };
        if w.hwnd == hwnd {
            region.order(&t.zorder);
            if !region.verify_slot_live(idx) {
                return None;
            }
            let offset = region.slots[idx].offset;
            // win32kfull 19041 zzzSetDesktop d4790..d47c2. Publish the
            // read-only tagDESKTOPINFO identity and shared heap view on
            // first mapping per thread. Never trust the TEB on lookup.
            let base = region.attach(desktop_id, teb)?;
            return Some((base + offset, offset));
        }
        if !region.refresh(idx) {
            return None;
        }
    }
    None
}

/// Shared retail `win32kfull!DWP_GetEnabledPopup` (`0x1c020c2d4`) traversal:
/// 1. Starts at `pwnd->spwndNext`, wraps once at `NULL` to `desktop->spwndChild`
///    (`zorder[0]`), and stops before revisiting `pwnd`.
/// 2. Requires the candidate to share `pwnd`'s input queue (`pti->pq`).
/// 3. Requires `(style & (WS_VISIBLE | WS_DISABLED)) == WS_VISIBLE` and live state.
/// 4. Walks the candidate's transitive owner chain (`spwndOwner`) looking for `pwnd`.
/// 5. Substitutes `_GhostWindowFromHungWindow(candidate)` when non-null and live.
pub(crate) fn enabled_popup_of(hwnd: usize) -> Option<usize> {
    if hwnd == 0 || hwnd == DESKTOP_HWND || hwnd == HWND_MESSAGE {
        return None;
    }
    let (target_tid, candidates, owners) = {
        let t = table().read().unwrap();
        let target_w = t.map.get(&hwnd)?;
        let target_tid = {
            let d = target_w.data();
            if d.destroying || !is_top_level(&d) || (d.style & ws::CHILD != 0) {
                return None;
            }
            target_w.tid
        };
        let pos = t.zorder.iter().position(|&h| h == hwnd)?;
        let mut owners = HashMap::with_capacity(t.zorder.len());
        let mut candidates = Vec::with_capacity(t.zorder.len().saturating_sub(1));
        for &h in &t.zorder {
            if let Some(w) = t.map.get(&h) {
                let d = w.data();
                if !d.destroying && is_top_level(&d) && (d.style & ws::CHILD == 0) {
                    owners.insert(h, d.owner);
                }
            }
        }
        for &cand in t.zorder[pos + 1..].iter().chain(t.zorder[..pos].iter()) {
            let Some(w) = t.map.get(&cand) else {
                continue;
            };
            let d = w.data();
            if d.destroying || !is_top_level(&d) || (d.style & ws::CHILD != 0) {
                continue;
            }
            let visible_enabled =
                d.visible && d.enabled && (d.style & (ws::VISIBLE | ws::DISABLED)) == ws::VISIBLE;
            if visible_enabled && d.owner != 0 {
                candidates.push((cand, w.tid));
            }
        }
        (target_tid, candidates, owners)
    };

    let matched = candidates.into_iter().find_map(|(cand, cand_tid)| {
        if !crate::user32::input::groups::same(target_tid, cand_tid) {
            return None;
        }
        let mut cur = owners.get(&cand).copied().unwrap_or(0);
        let max_hops = owners.len().min(64);
        for _ in 0..max_hops {
            if cur == 0 || cur == cand {
                return None;
            }
            if cur == hwnd {
                return Some(cand);
            }
            cur = owners.get(&cur).copied().unwrap_or(0);
        }
        None
    })?;

    let saved_err = crate::teb::last_error();
    let ghost = unsafe { ghost_window_from_hung(matched as HWND) as usize };
    crate::teb::set_last_error(saved_err);
    if ghost != 0 && get(ghost).is_some_and(|w| !w.data().destroying) {
        Some(ghost)
    } else {
        Some(matched)
    }
}

/// `win32u!NtUserMapDesktopObject(HANDLE h) -> PVOID`
/// (`win32kfull.sys` 26100.863 `0x1c01ef700`, `_MapDesktopObject` `0x1c01ef740`).
///
/// Bounded HWND-only Win11 26100 read-only desktop-heap projection for live
/// simple default-desktop top-level guest HWNDs. Does not alter `LastError`.
#[allow(non_snake_case)]
pub unsafe extern "win64" fn NtUserMapDesktopObject(h: HANDLE) -> LPVOID {
    let saved_err = crate::teb::last_error();
    let ptr = project_hwnd(h as usize).map_or(0, |(addr, _)| addr);
    crate::teb::set_last_error(saved_err);
    ptr as LPVOID
}

/// `win32u!NtUserDWP_GetEnabledPopupOffset(HWND hwnd) -> ULONG_PTR`
/// (`win32kfull.sys` 26100.863 `0x1c020c240`, `DWP_GetEnabledPopup` `0x1c020c2d4`).
///
/// Validates `hwnd` (setting `ERROR_INVALID_WINDOW_HANDLE` on invalid handles),
/// runs the shared retail `DWP_GetEnabledPopup` traversal, ensures the resulting
/// popup has a live read-only desktop-heap projection, and returns its byte offset
/// from the desktop-heap view base (`0` on failure or when no popup exists).
#[allow(non_snake_case)]
pub unsafe extern "win64" fn NtUserDWP_GetEnabledPopupOffset(hwnd: HWND) -> usize {
    let h = hwnd as usize;
    if h == 0 || matches!(h, 0xffff | usize::MAX) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    }
    if !super::super::misc::station::on_input_desktop() {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    }
    if h == DESKTOP_HWND {
        let _ = desktop_handle_allowed(h);
        return 0;
    }
    let Some(w) = get(h) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    };
    if w.data().destroying {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    }
    let caller_tid = crate::teb::thread_id();
    if !super::super::misc::station::same_desktop(caller_tid, w.tid) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    }
    let Some(popup_hwnd) = enabled_popup_of(h) else {
        return 0;
    };
    let saved_err = crate::teb::last_error();
    let offset = project_hwnd(popup_hwnd).map_or(0, |(_, off)| off);
    crate::teb::set_last_error(saved_err);
    offset
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};
    use std::sync::mpsc;

    struct ProjectionReset;
    impl ProjectionReset {
        fn reset_now() {
            let mut state = crate::thread::defer_lock(&PROJECTION);
            if let Some(region) = state.region.take() {
                let _ = unsafe { memory::release_guest_owned(region.owner) };
            }
            PROJECTION_ACTIVE.store(false, Ordering::Release);
        }

        fn new() -> Self {
            Self::reset_now();
            Self
        }
    }
    impl Drop for ProjectionReset {
        fn drop(&mut self) {
            Self::reset_now();
        }
    }

    unsafe fn make_win(style: u32, exstyle: u32, parent: HWND) -> HWND {
        let cls = crate::strings::to_wide_z("STATIC");
        CreateWindowExW(
            exstyle,
            cls.as_ptr(),
            null(),
            style,
            10,
            20,
            160,
            90,
            parent,
            0,
            null_mut(),
            null_mut(),
        )
    }

    unsafe fn rd_u16(base: *const u8, off: usize) -> u16 {
        base.add(off).cast::<u16>().read_unaligned()
    }
    unsafe fn rd_u32(base: *const u8, off: usize) -> u32 {
        base.add(off).cast::<u32>().read_unaligned()
    }
    unsafe fn rd_u64(base: *const u8, off: usize) -> u64 {
        base.add(off).cast::<u64>().read_unaligned()
    }
    unsafe fn rd_rect(base: *const u8, off: usize) -> RECT {
        RECT {
            left: base.add(off).cast::<i32>().read_unaligned(),
            top: base.add(off + 4).cast::<i32>().read_unaligned(),
            right: base.add(off + 8).cast::<i32>().read_unaligned(),
            bottom: base.add(off + 12).cast::<i32>().read_unaligned(),
        }
    }

    #[test]
    fn class_lookup_shares_window_record_and_tracks_extra_bytes() {
        use crate::misc::win32u::{NtUserGetWOWClass, NtUserWOWModuleUnload, UnicodeString};
        let _serial = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = ProjectionReset::new();
        let mut name = crate::strings::to_wide_z("ProjectedClass573");
        let mut descriptor = UnicodeString {
            length: (name.len() as u16 - 1) * 2,
            maximum_length: name.len() as u16 * 2,
            _pad: 0,
            buffer: name.as_mut_ptr(),
        };
        let instance = 0x1_2345_0000usize;
        let wc = class::WNDCLASS {
            style: class::CS_DBLCLKS,
            wndproc: register_typed_host_wndproc(defproc::DefWindowProcW),
            cls_extra: 17,
            wnd_extra: 8,
            instance,
            icon: 0,
            cursor: 0,
            background: 6,
            menu_name: 0,
            class_name: name.as_ptr() as usize,
        };
        unsafe {
            let atom = class::RegisterClassW(&wc);
            assert_ne!(atom, 0);
            let registration = class::find(&ClassName::Atom(atom)).unwrap();
            let hwnd = CreateWindowExW(0, name.as_ptr(), null(), ws::POPUP, 0, 0, 32, 32,
                null_mut(), 0, instance as HINSTANCE, null_mut());
            assert!(!hwnd.is_null());
            let wnd = NtUserMapDesktopObject(hwnd).cast::<u8>();
            assert!(!wnd.is_null());
            let base = wnd.sub(rd_u64(wnd, 8) as usize);
            let original = rd_u64(wnd, 0x80);
            SetClassLongPtrW(hwnd, 1, 0x1122334455667788);
            let cls = NtUserGetWOWClass(0x23450001usize as HINSTANCE, &descriptor).cast::<u8>();
            assert!(!cls.is_null());
            assert_eq!(original, rd_u64(wnd, 0x80));
            assert_eq!(NtUserWOWModuleUnload(0x2345usize as HANDLE), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(base.add(rd_u64(wnd, 0x80) as usize), cls);
            assert_eq!(rd_u16(cls, 2), atom);
            assert_eq!(rd_u32(cls, 12), 17);
            assert_eq!(rd_u64(cls, 0x59), 0x1122334455667788);
            SetClassWord(hwnd, 2, 0xabcd);
            assert_eq!(rd_u64(cls, 0x59) as usize, GetClassLongPtrW(hwnd, 1));
            assert_eq!(class::UnregisterClassW(name.as_ptr(), null_mut()), FALSE);
            assert_eq!(rd_u64(cls, 0x40), instance as u64);
            descriptor.length = 1;
            crate::teb::set_last_error(1234);
            assert!(NtUserGetWOWClass(null_mut(), &descriptor).is_null());
            assert_eq!(crate::teb::last_error(), 1234);
            descriptor.length = 2; // copy is NUL-terminated, not length-delimited
            assert_eq!(NtUserGetWOWClass(null_mut(), &descriptor).cast::<u8>(), cls);
            assert_ne!(DestroyWindow(hwnd), FALSE);
            assert_eq!(rd_u16(cls, 2), atom);
            assert_ne!(class::UnregisterClassW(name.as_ptr(), null_mut()), FALSE);
            assert_eq!(rd_u16(cls, 2), 0);
            assert_eq!(rd_u64(cls, 0x59), 0);
            assert!(!class::still_registered(&registration));
            let next = class::RegisterClassW(&wc);
            assert_ne!(next, 0);
            let second = NtUserGetWOWClass(null_mut(), &descriptor).cast::<u8>();
            assert!(!second.is_null() && second != cls);
            crate::thread::defer_lock(&PROJECTION).region.as_mut().unwrap().next_slot = MAX_SLOTS + 1;
            assert_eq!(NtUserGetWOWClass(null_mut(), &descriptor).cast::<u8>(), second);
            assert_eq!(NtUserWOWModuleUnload(0x2345usize as HANDLE), 1);
            assert_eq!(rd_u16(second, 2), 0);
            assert_ne!(class::RegisterClassW(&wc), 0);
            assert!(NtUserGetWOWClass(null_mut(), &descriptor).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
            assert_ne!(class::UnregisterClassW(name.as_ptr(), null_mut()), FALSE);
        }
    }

    #[test]
    fn system_menu_tracks_commands_class_and_retirement_without_requery() {
        use crate::user32::misc;
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = ProjectionReset::new();
        unsafe {
            let hwnd = make_win(ws::CAPTION | ws::SYSMENU, 0, null_mut());
            let popup = misc::GetSystemMenu(hwnd, FALSE);
            assert_ne!(popup, 0);
            let wnd = NtUserMapDesktopObject(hwnd).cast::<u8>();
            assert!(!wnd.is_null());
            let base = wnd.sub(rd_u64(wnd, 8) as usize);
            let cls = base.add(rd_u64(wnd, 0x80) as usize);
            let style = GetClassLongW(hwnd, GCL_STYLE);
            assert_eq!(rd_u32(cls, 8), style);
            SetClassLongW(hwnd, GCL_STYLE, (style ^ 0x200) as i32);
            let changed = rd_u32(cls, 8);
            SetClassLongW(hwnd, GCL_STYLE, style as i32);
            assert_eq!(changed, style ^ 0x200);
            let off = misc::NtUserGetSysMenuOffset(hwnd);
            assert_ne!(off, 0);
            assert_eq!(rd_u64(wnd, 0xa0) as usize, off);
            let outer = base.add(off);
            let bar = rd_u64(outer, 0) as usize;
            let mut info = [0u8; 48];
            info[0] = 48;
            assert_eq!(misc::GetMenuBarInfo(hwnd, -1, 0, info.as_mut_ptr()), TRUE);
            assert_eq!(rd_u64(info.as_ptr(), 24) as usize, bar);
            assert_eq!(misc::GetSubMenu(bar, 0), popup);
            let first = base.add(rd_u64(outer, 0x20) as usize);
            let inner = base.add(rd_u64(first, 0x10) as usize);
            assert_eq!(rd_u64(inner, 0) as usize, popup);
            assert_eq!(rd_u32(outer, 0x28), 0x0400_0000);
            assert_eq!(rd_u32(inner, 0x28), 0x0400_0501);
            let items = base.add(rd_u64(inner, 0x20) as usize);
            let close = (0..rd_u32(inner, 0x2c))
                .map(|i| items.add(i as usize * 0x70))
                .find(|&item| rd_u32(item, 8) == 0xf060)
                .unwrap();
            assert_eq!(misc::EnableMenuItem(popup, 0xf060, 3), 0);
            assert_eq!(rd_u32(close, 4) & 3, 3);
            let nested = misc::CreatePopupMenu();
            let label = crate::strings::to_wide_z("More");
            assert_eq!(misc::AppendMenuW(popup, 0x10, nested, label.as_ptr()), TRUE);
            assert_eq!(rd_u64(wnd, 0xa0), 0);
            assert_eq!(rd_u64(outer, 0), 0);
            assert_eq!(misc::NtUserGetSysMenuOffset(hwnd), 0);
            assert_eq!(misc::DeleteMenu(popup, 7, 0x400), TRUE);
            let second = misc::NtUserGetSysMenuOffset(hwnd);
            assert!(second > off);
            misc::GetSystemMenu(hwnd, TRUE);
            assert_eq!(rd_u64(wnd, 0xa0), 0);
            assert_eq!(rd_u64(base, second), 0);
            assert_eq!(misc::IsMenu(bar), FALSE);
            assert_eq!(DestroyWindow(hwnd), TRUE);
        }
    }

    #[test]
    fn map_desktop_object_projects_verified_fields_links_and_live_sync() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = ProjectionReset::new();
        unsafe {
            let root = make_win(ws::CAPTION | ws::SYSMENU, 0, null_mut());
            let owned = make_win(ws::POPUP, ws::EX_TOOLWINDOW, root);
            assert!(!root.is_null() && !owned.is_null());

            set_error(0x4321);
            let p_owned = NtUserMapDesktopObject(owned as HANDLE) as *const u8;
            assert!(!p_owned.is_null());
            assert_eq!(crate::teb::last_error(), 0x4321);

            // Mapping is owned private read-only memory (never executable).
            let mbi = memory::query(p_owned as usize).unwrap();
            assert_eq!(mbi.state, memory::MEM_COMMIT);
            assert_eq!(mbi.ty, memory::MEM_PRIVATE);
            assert_eq!(mbi.protect, memory::PAGE_READONLY);

            // Verified fields on initial projection.
            assert_eq!(rd_u64(p_owned, OFF_HEAD_H), owned as usize as u64);
            let off_owned = rd_u64(p_owned, OFF_PSELF) as usize;
            assert!(off_owned >= SLOT_STRIDE);
            assert_eq!(
                rd_u32(p_owned, OFF_EXSTYLE) & ws::EX_TOOLWINDOW,
                ws::EX_TOOLWINDOW
            );
            assert_eq!(rd_u32(p_owned, OFF_STYLE) & ws::VISIBLE, 0);
            assert_eq!(rd_u16(p_owned, OFF_FNID), 0);
            assert_eq!(rd_u64(p_owned, OFF_SPWND_PARENT), 0);
            assert_eq!(rd_u64(p_owned, OFF_SPWND_CHILD), 0);
            assert_eq!(rd_u32(p_owned, OFF_ZBID), 1);

            // Owner link rebases to `NtUserMapDesktopObject(root)` using `pwnd - pSelf + spwndOwner`.
            let off_owner = rd_u64(p_owned, OFF_SPWND_OWNER) as usize;
            assert!(off_owner >= SLOT_STRIDE);
            let view_base = (p_owned as usize) - off_owned;
            let p_root = NtUserMapDesktopObject(root as HANDLE) as *const u8;
            assert_eq!(view_base + off_owner, p_root as usize);
            assert_eq!(rd_u64(p_root, OFF_HEAD_H), root as usize as u64);
            assert_eq!(rd_u64(p_root, OFF_PSELF) as usize, off_owner);

            // Live Z-order links: `owned` is in front of `root`.
            assert_eq!(rd_u64(p_owned, OFF_SPWND_NEXT) as usize, off_owner);
            assert_eq!(rd_u64(p_root, OFF_SPWND_PREV) as usize, off_owned);

            // Live synchronization on ShowWindow, EnableWindow, MoveWindow, band, CoreWindow, reorder.
            ShowWindow(owned, SW_SHOWNOACTIVATE);
            assert_ne!(rd_u32(p_owned, OFF_STYLE) & ws::VISIBLE, 0);
            EnableWindow(owned, FALSE);
            assert_ne!(rd_u32(p_owned, OFF_STYLE) & ws::DISABLED, 0);
            EnableWindow(owned, TRUE);
            assert_eq!(rd_u32(p_owned, OFF_STYLE) & ws::DISABLED, 0);

            assert_eq!(MoveWindow(owned, 45, 55, 220, 130, FALSE), TRUE);
            let mut expected_rc = RECT::default();
            assert_eq!(GetWindowRect(owned, &mut expected_rc), TRUE);
            assert_eq!(rd_rect(p_owned, OFF_RC_WINDOW), expected_rc);
            let mut expected_cl = RECT::default();
            assert_eq!(GetClientRect(owned, &mut expected_cl), TRUE);
            let proj_cl = rd_rect(p_owned, OFF_RC_CLIENT);
            assert_eq!(proj_cl.width(), expected_cl.width());
            assert_eq!(proj_cl.height(), expected_cl.height());

            get(owned as usize).unwrap().data().window_band = ZBID_UIACCESS;
            assert_eq!(rd_u32(p_owned, OFF_ZBID), ZBID_UIACCESS);

            assert_eq!(SetCoreWindow(owned, TRUE), TRUE);
            assert_eq!(
                *p_owned.add(OFF_CORE_FLAGS) & CORE_FLAG_MEMBER,
                CORE_FLAG_MEMBER
            );

            assert_eq!(
                SetWindowPos(
                    root,
                    HWND_TOP as HWND,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                ),
                TRUE
            );
            assert_eq!(rd_u64(p_root, OFF_SPWND_NEXT) as usize, off_owned);
            assert_eq!(rd_u64(p_owned, OFF_SPWND_PREV) as usize, off_owner);

            // Destruction tombstones the old slot and never rebinds its address.
            assert_eq!(DestroyWindow(owned), TRUE);
            assert_eq!(rd_u64(p_owned, OFF_HEAD_H), 0);
            assert_eq!(rd_u16(p_owned, OFF_FNID), FNID_DELETED_BIT);
            assert_eq!(rd_u64(p_owned, OFF_SPWND_OWNER), 0);
            assert_eq!(rd_u64(p_root, OFF_SPWND_NEXT), 0);

            set_error(0x5555);
            assert!(NtUserMapDesktopObject(owned as HANDLE).is_null());
            assert_eq!(crate::teb::last_error(), 0x5555);

            let replacement = make_win(ws::POPUP, 0, root);
            assert!(!replacement.is_null());
            let p_replacement = NtUserMapDesktopObject(replacement as HANDLE) as *const u8;
            assert!(!p_replacement.is_null());
            assert_ne!(p_replacement, p_owned);
            assert_eq!(rd_u64(p_owned, OFF_HEAD_H), 0);

            assert_eq!(DestroyWindow(replacement), TRUE);
            assert_eq!(DestroyWindow(root), TRUE);
        }
    }

    #[test]
    fn map_desktop_object_rejects_unsupported_and_non_default_desktop_handles() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = ProjectionReset::new();
        unsafe {
            let root = make_win(ws::CAPTION | ws::SYSMENU, 0, null_mut());
            let child = make_win(ws::CHILD | ws::VISIBLE, 0, root);
            let msg_only = make_win(ws::POPUP, 0, HWND_MESSAGE as HWND);
            let reparented = make_win(ws::POPUP, 0, null_mut());
            let menu = super::super::misc::CreateMenu();
            assert!(
                !root.is_null()
                    && !child.is_null()
                    && !msg_only.is_null()
                    && !reparented.is_null()
                    && menu != 0
            );

            // Project `reparented` while top-level, then reparent it into `root` as a child.
            let p_reparented = NtUserMapDesktopObject(reparented as HANDLE) as *const u8;
            assert!(!p_reparented.is_null());
            let _ = set_parent(reparented, root);
            assert_eq!(rd_u64(p_reparented, OFF_HEAD_H), 0);
            assert_eq!(rd_u16(p_reparented, OFF_FNID), FNID_DELETED_BIT);

            set_error(0x7777);
            for rejected in [
                null_mut(),
                0xdead_beefusize as HANDLE,
                DESKTOP_HWND as HANDLE,
                HWND_MESSAGE as HANDLE,
                0xffffusize as HANDLE,
                ((root as usize) & 0xffff) as HANDLE,
                menu as HANDLE,
                child as HANDLE,
                msg_only as HANDLE,
                reparented as HANDLE,
            ] {
                assert!(
                    NtUserMapDesktopObject(rejected).is_null(),
                    "handle {rejected:p} must be rejected"
                );
                assert_eq!(crate::teb::last_error(), 0x7777);
            }

            // Switching to a non-interactive window station must reject default-desktop projections.
            let orig_station = super::super::misc::station::GetProcessWindowStation();
            let ws_name = crate::strings::to_wide_z("Projection516NonInteractiveStation");
            let alt_station = super::super::misc::station::CreateWindowStationW(
                ws_name.as_ptr(),
                0,
                0x000f_037f,
                null(),
            );
            assert_ne!(alt_station, 0);
            struct RestoreStation(usize, usize);
            impl Drop for RestoreStation {
                fn drop(&mut self) {
                    unsafe {
                        let _ = super::super::misc::station::SetProcessWindowStation(self.0);
                        let _ = super::super::misc::station::CloseWindowStation(self.1);
                    }
                }
            }
            assert_eq!(
                super::super::misc::station::SetProcessWindowStation(alt_station),
                TRUE
            );
            let _restore = RestoreStation(orig_station, alt_station);
            assert!(NtUserMapDesktopObject(root as HANDLE).is_null());
            assert_eq!(NtUserDWP_GetEnabledPopupOffset(root), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            drop(_restore);

            assert!(!NtUserMapDesktopObject(root as HANDLE).is_null());
            assert_eq!(super::super::misc::DestroyMenu(menu), TRUE);
            assert_eq!(DestroyWindow(msg_only), TRUE);
            assert_eq!(DestroyWindow(root), TRUE);
        }
    }

    #[test]
    fn enabled_popup_offset_matches_retail_zorder_transitive_queue_and_ghost() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = ProjectionReset::new();
        unsafe {
            // Invalid HWND sets ERROR_INVALID_WINDOW_HANDLE and returns 0.
            set_error(0);
            assert_eq!(NtUserDWP_GetEnabledPopupOffset(null_mut()), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            set_error(0);
            assert_eq!(NtUserDWP_GetEnabledPopupOffset(0xbad0_0000usize as HWND), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            let root = make_win(ws::CAPTION | ws::SYSMENU, 0, null_mut());
            let child = make_win(ws::CHILD | ws::VISIBLE, 0, root);
            assert!(!root.is_null() && !child.is_null());

            // Valid window with no popup preserves LastError and returns 0.
            set_error(0x2468);
            assert_eq!(NtUserDWP_GetEnabledPopupOffset(root), 0);
            assert_eq!(crate::teb::last_error(), 0x2468);
            assert_eq!(NtUserDWP_GetEnabledPopupOffset(child), 0);
            assert_eq!(crate::teb::last_error(), 0x2468);
            assert_eq!(NtUserDWP_GetEnabledPopupOffset(DESKTOP_HWND as HWND), 0);
            assert_eq!(crate::teb::last_error(), 0x2468);

            let p_root = NtUserMapDesktopObject(root as HANDLE) as *const u8;
            assert!(!p_root.is_null());
            let view_base = (p_root as usize) - (rd_u64(p_root, OFF_PSELF) as usize);

            // Retail Z-order traversal starts at `root->spwndNext`, then wraps to front.
            let below = make_win(ws::POPUP, 0, root);
            let above = make_win(ws::POPUP, 0, root);
            ShowWindow(below, SW_SHOWNOACTIVATE);
            ShowWindow(above, SW_SHOWNOACTIVATE);
            assert_eq!(
                SetWindowPos(
                    below,
                    root,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                ),
                TRUE
            );
            assert_eq!(
                SetWindowPos(
                    above,
                    HWND_TOP as HWND,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                ),
                TRUE
            );
            // Z-order is `[above, root, below]`: `root->spwndNext` hits `below` first.
            assert_eq!(GetWindow(root, GW_ENABLEDPOPUP), below);
            let off_below = NtUserDWP_GetEnabledPopupOffset(root);
            assert!(off_below >= SLOT_STRIDE);
            let pwnd_below = (view_base + off_below) as *const u8;
            assert_eq!(rd_u64(pwnd_below, OFF_HEAD_H), below as usize as u64);
            assert_eq!(rd_u64(pwnd_below, OFF_PSELF) as usize, off_below);
            assert_eq!(rd_u32(pwnd_below, OFF_ZBID), 1);
            assert_eq!(
                pwnd_below as usize,
                NtUserMapDesktopObject(below as HANDLE) as usize
            );

            // Disabling `below` causes wrap-around to `above`.
            EnableWindow(below, FALSE);
            assert_eq!(GetWindow(root, GW_ENABLEDPOPUP), above);
            let off_above = NtUserDWP_GetEnabledPopupOffset(root);
            assert_eq!(
                view_base + off_above,
                NtUserMapDesktopObject(above as HANDLE) as usize
            );

            // Transitive ownership (`nested -> mid -> root`) even when `mid` is hidden/disabled.
            ShowWindow(above, SW_HIDE);
            let mid = make_win(ws::POPUP, 0, root);
            let nested = make_win(ws::POPUP, 0, mid);
            EnableWindow(mid, FALSE);
            ShowWindow(nested, SW_SHOWNOACTIVATE);
            assert_eq!(GetWindow(root, GW_ENABLEDPOPUP), nested);
            let off_nested = NtUserDWP_GetEnabledPopupOffset(root);
            assert_eq!(
                view_base + off_nested,
                NtUserMapDesktopObject(nested as HANDLE) as usize
            );

            // Ghost window substitution (`_GhostWindowFromHungWindow`).
            let ghost = make_win(ws::POPUP, 0, null_mut());
            assert_eq!(register_ghost_window(ghost, nested), TRUE);
            assert_eq!(GetWindow(root, GW_ENABLEDPOPUP), ghost);
            let off_ghost = NtUserDWP_GetEnabledPopupOffset(root);
            assert_eq!(
                view_base + off_ghost,
                NtUserMapDesktopObject(ghost as HANDLE) as usize
            );
            assert_eq!(DestroyWindow(ghost), TRUE);

            // Immersive band filtering: kernel offset & InternalGetWindow keep it; GetWindow hides it.
            get(nested as usize).unwrap().data().window_band = 4;
            let off_immersive = NtUserDWP_GetEnabledPopupOffset(root);
            assert_eq!(off_immersive, off_nested);
            assert_eq!(
                rd_u32((view_base + off_immersive) as *const u8, OFF_ZBID),
                4
            );
            assert_eq!(
                crate::user32::u_enum::internal_get_window(root, GW_ENABLEDPOPUP),
                nested
            );
            assert_eq!(GetWindow(root, GW_ENABLEDPOPUP), null_mut());
            get(nested as usize).unwrap().data().window_band = 1;
            ShowWindow(nested, SW_HIDE);

            // Same input queue requirement (`AttachThreadInput`).
            let caller_tid = message::current_queue().tid;
            let root_usize = root as usize;
            let (tx, rx) = mpsc::channel();
            let (done_tx, done_rx) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                let wtid = message::current_queue().tid;
                let foreign = make_win(ws::POPUP, 0, root_usize as HWND);
                ShowWindow(foreign, SW_SHOWNOACTIVATE);
                tx.send((wtid, foreign as usize)).unwrap();
                done_rx.recv().unwrap();
                assert_eq!(DestroyWindow(foreign), TRUE);
            });
            let (worker_tid, foreign_usize) = rx.recv().unwrap();
            let foreign = foreign_usize as HWND;

            // Unattached thread's owned popup is ignored.
            assert_eq!(GetWindow(root, GW_ENABLEDPOPUP), null_mut());
            assert_eq!(NtUserDWP_GetEnabledPopupOffset(root), 0);

            // Attaching input queues exposes the cross-thread owned popup.
            assert_eq!(
                crate::user32::input::AttachThreadInput(caller_tid, worker_tid, TRUE),
                TRUE
            );
            assert_eq!(GetWindow(root, GW_ENABLEDPOPUP), foreign);
            let off_foreign = NtUserDWP_GetEnabledPopupOffset(root);
            assert_eq!(
                view_base + off_foreign,
                NtUserMapDesktopObject(foreign as HANDLE) as usize
            );

            // Detaching hides it again.
            assert_eq!(
                crate::user32::input::AttachThreadInput(caller_tid, worker_tid, FALSE),
                TRUE
            );
            assert_eq!(GetWindow(root, GW_ENABLEDPOPUP), null_mut());
            assert_eq!(NtUserDWP_GetEnabledPopupOffset(root), 0);

            done_tx.send(()).unwrap();
            worker.join().unwrap();

            assert_eq!(DestroyWindow(nested), TRUE);
            assert_eq!(DestroyWindow(mid), TRUE);
            assert_eq!(DestroyWindow(above), TRUE);
            assert_eq!(DestroyWindow(below), TRUE);
            assert_eq!(DestroyWindow(root), TRUE);
        }
    }

    #[test]
    fn tampered_or_freed_projection_fails_closed_without_rebinding() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = ProjectionReset::new();
        unsafe {
            // Case A: guest VirtualProtect tampering invalidates the region.
            let w1 = make_win(ws::CAPTION | ws::SYSMENU, 0, null_mut());
            let p1 = NtUserMapDesktopObject(w1 as HANDLE) as *mut u8;
            assert!(!p1.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                memory::VirtualProtect(
                    p1 as *mut std::ffi::c_void,
                    TAGWND_SIZE,
                    memory::PAGE_READWRITE,
                    &mut old_prot,
                ),
                TRUE
            );
            assert_eq!(old_prot, memory::PAGE_READONLY);
            assert!(NtUserMapDesktopObject(w1 as HANDLE).is_null());
            // Subsequent mutation must not fault or trust tampered memory.
            ShowWindow(w1, SW_SHOWNOACTIVATE);
            assert_eq!(DestroyWindow(w1), TRUE);

            // Case B: guest VirtualFree invalidates the GuestReservation generation.
            ProjectionReset::reset_now();
            let w2 = make_win(ws::CAPTION | ws::SYSMENU, 0, null_mut());
            let p2 = NtUserMapDesktopObject(w2 as HANDLE) as *const u8;
            assert!(!p2.is_null());
            let off2 = rd_u64(p2, OFF_PSELF) as usize;
            let base = (p2 as usize) - off2;
            assert_eq!(
                memory::VirtualFree(base as *mut std::ffi::c_void, 0, memory::MEM_RELEASE),
                TRUE
            );
            assert!(NtUserMapDesktopObject(w2 as HANDLE).is_null());
            assert_eq!(NtUserDWP_GetEnabledPopupOffset(w2), 0);
            ShowWindow(w2, SW_SHOWNOACTIVATE);
            assert_eq!(DestroyWindow(w2), TRUE);
        }
    }
}
