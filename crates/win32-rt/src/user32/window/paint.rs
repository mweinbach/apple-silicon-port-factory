//! Window shapes and per-window update regions. Adapted from Wine 12.0-rc2
//! dlls/user32/win.c, dlls/win32u/{window,dce}.c, and server/window.c.
//! Copyright 1993, 1994, 1995, 2001, 2004, 2005, 2008 Alexandre Julliard,
//! 1996, 1997, 1999 Alex Korobka. LGPL-2.1-or-later.

use super::*;
use crate::misc::gdi32::{self as gdi, RegionData};

const INVALID_HANDLE: u32 = 6;
const NOT_ENOUGH_MEMORY: u32 = 8;
const CLIPCHILDREN: u32 = 0x0200_0000;
const RDW_INVALIDATE: u32 = 0x0001;
const RDW_INTERNALPAINT: u32 = 0x0002;
const RDW_ERASE: u32 = 0x0004;
const RDW_VALIDATE: u32 = 0x0008;
const RDW_NOINTERNALPAINT: u32 = 0x0010;
const RDW_NOERASE: u32 = 0x0020;
const RDW_NOCHILDREN: u32 = 0x0040;
const RDW_ALLCHILDREN: u32 = 0x0080;
const RDW_UPDATENOW: u32 = 0x0100;
const RDW_ERASENOW: u32 = 0x0200;
const RDW_FRAME: u32 = 0x0400;
const RDW_NOFRAME: u32 = 0x0800;
const SWP_NOCOPYBITS: u32 = 0x0100;
const CS_VREDRAW: u32 = 0x0001;
const CS_HREDRAW: u32 = 0x0002;

// All update regions are stored in client coordinates. Window shapes use
// outer-window coordinates and are translated only for clipping.
pub(super) struct PaintState {
    dirty: RegionData,
    erase: bool,
    delayed_erase: bool,
    frame: bool,
    internal: bool,
    // A nested BeginPaint must restore the previous clip, independently of
    // the application's GDI clip and SaveDC stack.
    sessions: Vec<RegionData>,
}

impl Default for PaintState {
    fn default() -> Self {
        Self {
            dirty: RegionData::empty(),
            erase: false,
            delayed_erase: false,
            frame: false,
            internal: false,
            sessions: Vec::new(),
        }
    }
}

impl PaintState {
    pub(super) fn painting(&self) -> bool {
        !self.sessions.is_empty()
    }

    fn pending(&self) -> bool {
        self.internal || self.frame || !self.dirty.rects.is_empty()
    }

    fn clear(&mut self) {
        self.dirty = RegionData::empty();
        self.erase = false;
        self.delayed_erase = false;
        self.frame = false;
        self.internal = false;
    }
}

fn queue_pending(w: &Window) -> bool {
    let d = w.data();
    d.visible && !d.destroying && d.paint.pending()
}

// Queue filtering can inspect window ancestry under the wait lock. Drop the
// window lock before touching a queue, then reconcile concurrent changes.
fn sync_queue(w: &Window) {
    let Some(queue) = message::queue_of(w.tid) else {
        return;
    };
    loop {
        let pending = queue_pending(w);
        if pending {
            queue.invalidate(w.hwnd);
        } else {
            queue.validate(w.hwnd);
        }
        if pending == queue_pending(w) {
            break;
        }
    }
}

// Nonclient changes do not enlarge the application's dirty client area.
pub(crate) fn invalidate_frame(hwnd: usize) {
    let Some(w) = get(hwnd) else { return };
    w.data().paint.frame = true;
    sync_queue(&w);
}

// Called after the queue guard is dropped on PM_REMOVE and before a
// synchronous paint. Internal requests are coalesced until delivery. An
// ordinary update area keeps generating WM_PAINT until validated.
pub(in crate::user32) fn consume_internal_paint(hwnd: usize) {
    let Some(w) = get(hwnd) else { return };
    let consumed = std::mem::take(&mut w.data().paint.internal);
    if consumed {
        sync_queue(&w);
    }
}

pub(super) fn bounds(region: &RegionData) -> RECT {
    let r = region.extents;
    RECT::new(r.left, r.top, r.right, r.bottom)
}

pub(super) fn translate(region: &mut RegionData, dx: i32, dy: i32) -> Option<()> {
    if region.rects.is_empty() {
        return Some(());
    }
    let r = region.extents;
    r.left.checked_add(dx)?;
    r.right.checked_add(dx)?;
    r.top.checked_add(dy)?;
    r.bottom.checked_add(dy)?;
    region.offset(dx, dy);
    Some(())
}

// As in Wine server/window.c, input/output regions follow WS_EX_LAYOUTRTL.
// Internally keep every region physical so child translation, hit testing
// and the independent GDI system clip all use the same coordinate space.
pub(super) fn mirror_for_window(w: &Window, region: &mut RegionData, outer: bool) -> bool {
    let rect = {
        let d = w.data();
        if d.exstyle & EX_LAYOUTRTL == 0 {
            return true;
        }
        if outer {
            d.rect
        } else {
            d.client
        }
    };
    let ok = rect
        .right
        .checked_sub(rect.left)
        .is_some_and(|width| gdi::mirror_region(region, width) != FALSE);
    if !ok {
        set_error(e::INVALID_PARAMETER);
    }
    ok
}

pub(super) fn client_region(d: &WinData) -> Option<RegionData> {
    if d.minimized || d.client.right <= d.client.left || d.client.bottom <= d.client.top {
        return Some(RegionData::empty());
    }
    let width = d.client.right.checked_sub(d.client.left)?;
    let height = d.client.bottom.checked_sub(d.client.top)?;
    let Some(shape) = &d.shape else {
        return Some(RegionData::from_rect(0, 0, width, height));
    };
    let x = d.client.left.checked_sub(d.rect.left)?;
    let y = d.client.top.checked_sub(d.rect.top)?;
    let client = RegionData::from_rect(x, y, x.checked_add(width)?, y.checked_add(height)?);
    let mut clipped = RegionData::intersect(shape, &client)?;
    translate(&mut clipped, x.checked_neg()?, y.checked_neg()?)?;
    Some(clipped)
}

fn apply(d: &mut WinData, input: Option<&RegionData>, flags: u32) -> Option<RegionData> {
    let client = client_region(d)?;
    let affected = match input {
        Some(r) => RegionData::intersect(r, &client)?,
        None => client,
    };
    let state = &mut d.paint;
    if flags & RDW_INVALIDATE != 0 {
        if !affected.rects.is_empty() {
            state.dirty = RegionData::union(&state.dirty, &affected)?;
            state.erase |= flags & RDW_ERASE != 0;
            state.frame |= flags & RDW_FRAME != 0;
        }
    } else if flags & RDW_VALIDATE != 0 {
        state.dirty = if input.is_none() {
            RegionData::empty()
        } else {
            RegionData::subtract(&state.dirty, &affected)?
        };
        if state.dirty.rects.is_empty() || flags & RDW_NOERASE != 0 {
            state.erase = false;
            state.delayed_erase = false;
        }
        if state.dirty.rects.is_empty() || flags & RDW_NOFRAME != 0 {
            state.frame = false;
        }
    }
    if flags & RDW_INTERNALPAINT != 0 {
        state.internal = true;
    } else if flags & RDW_NOINTERNALPAINT != 0 {
        state.internal = false;
    }
    Some(affected)
}

fn include_children(d: &WinData, flags: u32) -> bool {
    flags & RDW_NOCHILDREN == 0
        && !d.minimized
        && (d.style & CLIPCHILDREN == 0 || flags & RDW_ALLCHILDREN != 0)
}

// Window callbacks are dispatched only after the complete update tree
// has been changed. No GDI, queue, or HWND guard survives a callback.
fn update_tree(w: &Window, input: Option<&RegionData>, flags: u32, depth: usize) -> Option<()> {
    if depth >= 64 {
        return None;
    }
    let (affected, descend) = {
        let mut d = w.data();
        if !d.visible || d.message_only || d.destroying {
            return Some(());
        }
        let affected = apply(&mut d, input, flags)?;
        (affected, include_children(&d, flags))
    };
    sync_queue(w);
    if !descend || affected.rects.is_empty() {
        return Some(());
    }
    let child_flags = if flags & RDW_INVALIDATE != 0 {
        flags | RDW_FRAME | RDW_ERASE
    } else {
        flags
    };
    for child in children_of(w.hwnd) {
        let Some(child) = get(child) else { continue };
        let (visible, rect, client) = {
            let d = child.data();
            (d.visible, d.rect, d.client)
        };
        if !visible {
            continue;
        }
        let (rect, client) = physical_child_rects(w.hwnd, rect, client)?;
        let outer = RegionData::from_rect(rect.left, rect.top, rect.right, rect.bottom);
        let mut local = RegionData::intersect(&affected, &outer)?;
        if local.rects.is_empty() {
            continue;
        }
        translate(
            &mut local,
            client.left.checked_neg()?,
            client.top.checked_neg()?,
        )?;
        update_tree(&child, Some(&local), child_flags, depth + 1)?;
    }
    Some(())
}

pub(super) fn invalidate(w: &Window) {
    if update_tree(w, None, RDW_INVALIDATE | RDW_ERASE, 0).is_none() {
        set_error(NOT_ENOUGH_MEMORY);
    }
}

// Keep the old client extent, visibility and shape until the geometry
// change has committed. No window lock survives the subsequent ancestor
// walk, region propagation or message-queue update.
pub(super) struct Previous {
    rect: RECT,
    client: RECT,
    visible: bool,
    shape: Option<RegionData>,
}

impl Previous {
    pub(super) fn capture_position(d: &WinData, flags: u32) -> Self {
        let mut old = Self::capture(d);
        // ShowWindow has already committed WS_MINIMIZE before positioning
        // the iconic window. Its old rectangle still exposed client pixels.
        if flags & SWP_STATECHANGED != 0 && d.minimized {
            old.visible = d.visible && !d.message_only;
        }
        old
    }

    pub(super) fn capture(d: &WinData) -> Self {
        Self {
            rect: d.rect,
            client: d.client,
            visible: d.visible && !d.minimized && !d.message_only,
            shape: d.shape.clone(),
        }
    }

    // Return the physical outer area in the parent's client coordinates
    // and the unobscured client area in this window's coordinates. Cropping
    // to the parent is separate from WS_CLIPCHILDREN's paint-time clip.
    fn child_areas(
        &self,
        parent: usize,
        parent_region: &RegionData,
    ) -> Option<(RegionData, RegionData, RECT)> {
        let (rect, client) = physical_child_rects(parent, self.rect, self.client)?;
        if !self.visible {
            return Some((RegionData::empty(), RegionData::empty(), client));
        }
        let mut outer = RegionData::from_rect(rect.left, rect.top, rect.right, rect.bottom);
        outer = RegionData::intersect(&outer, parent_region)?;
        if let Some(mut shape) = self.shape.clone() {
            translate(&mut shape, rect.left, rect.top)?;
            outer = RegionData::intersect(&outer, &shape)?;
        }
        let mut local = RegionData::intersect(
            &outer,
            &RegionData::from_rect(client.left, client.top, client.right, client.bottom),
        )?;
        translate(
            &mut local,
            client.left.checked_neg()?,
            client.top.checked_neg()?,
        )?;
        Some((outer, local, client))
    }
}

// A shrink or a shape change also clips pending damage for descendants,
// even when SWP_NOREDRAW suppresses generation of newly exposed damage.
fn crop_tree(w: &Window, visible: &RegionData, depth: usize) -> Option<()> {
    if depth >= 64 {
        return None;
    }
    let had_damage = {
        let mut d = w.data();
        let s = &mut d.paint;
        let dirty = !s.dirty.rects.is_empty();
        if dirty {
            s.dirty = RegionData::intersect(&s.dirty, visible).unwrap_or_else(|| visible.clone());
            if s.dirty.rects.is_empty() {
                s.erase = false;
                s.delayed_erase = false;
                s.frame = false;
            }
        }
        dirty
    };
    if had_damage {
        sync_queue(w);
    }
    for h in children_of(w.hwnd) {
        let Some(child) = get(h) else { continue };
        if child.class.name.eq_ignore_ascii_case("ComboLBox") && controls::floating_combo_list(h) {
            continue;
        }
        let snapshot = Previous::capture(&child.data());
        let (_, local, _) = snapshot.child_areas(w.hwnd, visible)?;
        crop_tree(&child, &local, depth + 1)?;
    }
    Some(())
}

pub(super) enum Change {
    Position(u32),
    Shape(bool),
    Surface,
}

pub(super) fn geometry_changed(w: &Window, before: Previous, change: Change) {
    if update_geometry(w, before, change).is_none() {
        set_error(NOT_ENOUGH_MEMORY);
    }
    dce::refresh(w);
}

fn update_geometry(w: &Window, before: Previous, change: Change) -> Option<()> {
    let (after, parent, mut visible) = {
        let d = w.data();
        let parent = if d.style & ws::CHILD == 0 {
            0
        } else {
            d.parent
        };
        (Previous::capture(&d), parent, client_region(&d)?)
    };
    let parent = if w.class.name.eq_ignore_ascii_case("ComboLBox")
        && controls::floating_combo_list(w.hwnd)
    {
        0
    } else {
        parent
    };
    let (redraw, frame, discard) = match change {
        Change::Position(flags) => (
            flags & SWP_NOREDRAW == 0,
            flags & SWP_FRAMECHANGED != 0,
            flags & (SWP_NOCOPYBITS | SWP_STATECHANGED) != 0,
        ),
        Change::Shape(redraw) => (redraw, true, true),
        Change::Surface => (true, false, false),
    };
    let moved = before.rect != after.rect || before.client != after.client;
    if !frame && !moved && before.visible == after.visible {
        return Some(());
    }
    let mut old_visible = if before.visible {
        RegionData::from_rect(0, 0, before.client.width(), before.client.height())
    } else {
        RegionData::empty()
    };
    let mut parent_damage = None;
    if let Some(p) = get(parent) {
        if unsafe { IsWindowVisible(p.hwnd as HWND) } == FALSE {
            hide(w);
            return Some(());
        }
        let parent_region = drawing::visible_region(&p, true)?;
        let (old_outer, old_local, _) = before.child_areas(parent, &parent_region)?;
        let (new_outer, new_local, client) = after.child_areas(parent, &parent_region)?;
        old_visible = old_local;
        visible = new_local;
        if redraw && before.visible {
            parent_damage = Some((p, RegionData::subtract(&old_outer, &new_outer)?, client));
        }
    }
    if !after.visible {
        hide(w);
    } else {
        crop_tree(w, &visible, 0)?;
    }
    if !redraw {
        return Some(());
    }
    if let Some((p, mut damage, client)) = parent_damage {
        // Moving a dirty child exposes its old area. Its outstanding
        // update also maps to the new location, including descendants.
        if moved && after.visible {
            let mut pending = pending_region(w);
            translate(&mut pending, client.left, client.top)?;
            damage = RegionData::union(&damage, &pending)?;
        }
        if !damage.rects.is_empty() {
            update_tree(
                &p,
                Some(&damage),
                RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
                0,
            )?;
        }
    }
    if !after.visible || matches!(change, Change::Surface) {
        return Some(());
    }
    let width_changed = before.client.width() != after.client.width();
    let height_changed = before.client.height() != after.client.height();
    let style = w.class.style.load(Ordering::Relaxed);
    let full = discard
        || (width_changed && style & CS_HREDRAW != 0)
        || (height_changed && style & CS_VREDRAW != 0);
    let exposed = if full {
        visible
    } else {
        RegionData::subtract(&visible, &old_visible)?
    };
    if !exposed.rects.is_empty() {
        update_tree(
            w,
            Some(&exposed),
            RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN,
            0,
        )?;
    } else if (frame || width_changed || height_changed) && after.rect != after.client {
        w.data().paint.frame = true;
        sync_queue(w);
    }
    Some(())
}

pub(super) fn pending_region(w: &Window) -> RegionData {
    w.data().paint.dirty.clone()
}

pub(super) fn invalidate_region(
    w: &Window,
    r: &RegionData,
    erase: bool,
    all_children: bool,
) -> bool {
    let mut flags = RDW_INVALIDATE;
    if erase {
        flags |= RDW_ERASE;
    }
    if all_children {
        flags |= RDW_ALLCHILDREN;
    }
    update_tree(w, Some(r), flags, 0).is_some()
}

pub(super) fn hide(w: &Window) {
    let mut stack = children_of(w.hwnd);
    let mut seen = std::collections::HashSet::new();
    w.data().paint.clear();
    sync_queue(w);
    while let Some(hwnd) = stack.pop() {
        if seen.insert(hwnd) {
            if let Some(child) = get(hwnd) {
                child.data().paint.clear();
                sync_queue(&child);
                stack.extend(children_of(hwnd));
            }
        }
    }
}

pub unsafe extern "win64" fn SetWindowRgn(hwnd: HWND, hrgn: usize, redraw: BOOL) -> i32 {
    // Validate HWND before transferring ownership. The consumed input HRGN
    // cannot subsequently be deleted or modified by the guest.
    let Some(w) = require(hwnd as usize) else {
        return 0;
    };
    let shape = if hrgn == 0 {
        None
    } else if let Some(mut region) = gdi::snapshot_region(hrgn) {
        if !mirror_for_window(&w, &mut region, true) {
            return 0;
        }
        if gdi::take_region(hrgn).is_none() {
            set_error(INVALID_HANDLE);
            return 0;
        }
        Some(region)
    } else {
        set_error(INVALID_HANDLE);
        return 0;
    };
    let before = {
        let mut d = w.data();
        let before = Previous::capture(&d);
        d.shape = shape;
        before
    };
    geometry_changed(&w, before, Change::Shape(redraw != 0));
    let mut flags = SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
    if redraw == 0 {
        flags |= SWP_NOREDRAW;
    }
    SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0, flags);
    TRUE
}

pub unsafe extern "win64" fn GetWindowRgn(hwnd: HWND, hrgn: usize) -> i32 {
    let Some(w) = require(hwnd as usize) else {
        return 0;
    };
    let Some(mut shape) = window_shape(w.hwnd) else {
        return 0;
    };
    if !mirror_for_window(&w, &mut shape, true) {
        return 0;
    }
    gdi::replace_region(hrgn, shape)
}

pub unsafe extern "win64" fn GetWindowRgnBox(hwnd: HWND, out: *mut RECT) -> i32 {
    if out.is_null() || !guest_buffer(out, 1, true) {
        return 0;
    }
    let Some(w) = require(hwnd as usize) else {
        return 0;
    };
    let Some(mut shape) = window_shape(w.hwnd) else {
        return 0;
    };
    if !mirror_for_window(&w, &mut shape, true) {
        return 0;
    }
    out.write_unaligned(bounds(&shape));
    shape.complexity()
}

pub unsafe extern "win64" fn InvalidateRgn(hwnd: HWND, hrgn: usize, erase: BOOL) -> BOOL {
    if hwnd.is_null() {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    let flags = RDW_INVALIDATE | if erase != 0 { RDW_ERASE } else { 0 };
    RedrawWindow(hwnd, std::ptr::null(), hrgn, flags)
}

pub unsafe extern "win64" fn ValidateRgn(hwnd: HWND, hrgn: usize) -> BOOL {
    if hwnd.is_null() {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    RedrawWindow(hwnd, std::ptr::null(), hrgn, RDW_VALIDATE)
}

pub unsafe extern "win64" fn InvalidateRect(hwnd: HWND, rect: *const RECT, erase: BOOL) -> BOOL {
    if hwnd.is_null() {
        return RedrawWindow(
            hwnd,
            std::ptr::null(),
            0,
            RDW_ALLCHILDREN | RDW_INVALIDATE | RDW_FRAME | RDW_ERASE | RDW_ERASENOW,
        );
    }
    let flags = RDW_INVALIDATE | if erase != 0 { RDW_ERASE } else { 0 };
    RedrawWindow(hwnd, rect, 0, flags)
}

pub unsafe extern "win64" fn ValidateRect(hwnd: HWND, rect: *const RECT) -> BOOL {
    if hwnd.is_null() {
        return InvalidateRect(hwnd, std::ptr::null(), TRUE);
    }
    RedrawWindow(hwnd, rect, 0, RDW_VALIDATE)
}

pub unsafe extern "win64" fn RedrawWindow(
    hwnd: HWND,
    rect: *const RECT,
    hrgn: usize,
    flags: u32,
) -> BOOL {
    let input = if hrgn != 0 {
        let Some(region) = gdi::snapshot_region(hrgn) else {
            set_error(INVALID_HANDLE);
            return FALSE;
        };
        Some(region)
    } else if !rect.is_null() {
        if !guest_buffer(rect, 1, false) {
            return FALSE;
        }
        let r = rect.read_unaligned();
        Some(RegionData::from_rect(r.left, r.top, r.right, r.bottom))
    } else {
        None
    };
    let desktop = hwnd.is_null() || hwnd as usize == DESKTOP_HWND;
    let roots = if desktop {
        if flags & RDW_NOCHILDREN != 0 {
            return TRUE;
        }
        top_level_windows()
    } else if require(hwnd as usize).is_some() {
        vec![hwnd as usize]
    } else {
        return FALSE;
    };
    for root in roots {
        let Some(w) = get(root) else { continue };
        if IsWindowVisible(root as HWND) == FALSE {
            continue;
        }
        if flags & (RDW_INVALIDATE | RDW_VALIDATE | RDW_INTERNALPAINT | RDW_NOINTERNALPAINT) != 0 {
            let mut local = input.clone();
            if desktop {
                if let Some(r) = &mut local {
                    let client = w.data().client;
                    if translate(r, client.left.saturating_neg(), client.top.saturating_neg())
                        .is_none()
                    {
                        set_error(e::INVALID_PARAMETER);
                        return FALSE;
                    }
                }
            } else if let Some(r) = &mut local {
                if !mirror_for_window(&w, r, false) {
                    return FALSE;
                }
            }
            if update_tree(&w, local.as_ref(), flags, 0).is_none() {
                set_error(NOT_ENOUGH_MEMORY);
                return FALSE;
            }
        }
        if flags & (RDW_UPDATENOW | RDW_ERASENOW) != 0 {
            paint_now(&w, flags, 0);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn UpdateWindow(hwnd: HWND) -> BOOL {
    if hwnd.is_null() {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    RedrawWindow(hwnd, std::ptr::null(), 0, RDW_UPDATENOW | RDW_ALLCHILDREN)
}

// DefWindowProc suppresses painting through the visibility bit without
// the activation, placement or WM_SHOWWINDOW side effects of ShowWindow.
pub(in crate::user32) unsafe fn set_redraw(hwnd: usize, redraw: bool) {
    let Some(w) = get(hwnd) else { return };
    if !redraw {
        RedrawWindow(
            hwnd as HWND,
            std::ptr::null(),
            0,
            RDW_VALIDATE | RDW_ALLCHILDREN,
        );
    }
    {
        let mut d = w.data();
        d.visible = redraw;
        if redraw {
            d.style |= ws::VISIBLE;
        } else {
            d.style &= !ws::VISIBLE;
        }
    }
    sync_queue(&w);
}

pub(in crate::user32) unsafe fn sync_paint(hwnd: usize) {
    if exists(hwnd) {
        RedrawWindow(
            hwnd as HWND,
            std::ptr::null(),
            0,
            RDW_ERASENOW | RDW_ERASE | RDW_ALLCHILDREN,
        );
    }
}

unsafe fn paint_now(w: &Window, flags: u32, depth: usize) {
    if depth >= 64 {
        return;
    }
    let (pending, descend) = {
        let d = w.data();
        if !d.visible || d.message_only {
            return;
        }
        (d.paint.pending(), include_children(&d, flags))
    };
    if pending {
        if flags & RDW_UPDATENOW != 0 {
            consume_internal_paint(w.hwnd);
            send_message(w.hwnd, wm::PAINT, 0, 0);
        } else {
            let _ = paint_region(w, true, false);
        }
    }
    if descend {
        for h in children_of(w.hwnd) {
            if let Some(child) = get(h) {
                paint_now(&child, flags, depth + 1);
            }
        }
    }
}

struct Paint {
    region: RegionData,
    hdc: usize,
    erase: bool,
    internal: bool,
    clip: RECT,
}

fn pop_clip(w: &Window, hdc: usize) -> bool {
    let previous = {
        let mut d = w.data();
        if d.paint.sessions.pop().is_none() {
            return false;
        }
        d.paint.sessions.last().cloned()
    };
    gdi::set_paint_clip(hdc, previous)
}

unsafe fn paint_region(w: &Window, erase: bool, consume: bool) -> Option<Paint> {
    let (region, frame, erase_now, mut need_erase, internal) = {
        let mut d = w.data();
        let s = &mut d.paint;
        let frame = erase && std::mem::take(&mut s.frame);
        let erase_now = erase && std::mem::take(&mut s.erase) && !s.dirty.rects.is_empty();
        let delayed = s.delayed_erase;
        let internal = s.internal;
        let region = if consume {
            let dirty = std::mem::replace(&mut s.dirty, RegionData::empty());
            s.clear();
            dirty
        } else {
            s.dirty.clone()
        };
        (region, frame, erase_now, delayed, internal)
    };
    // Consume before callbacks. Fresh invalidation from WM_ERASEBKGND stays
    // pending when the outer BeginPaint eventually returns.
    if consume || frame {
        sync_queue(w);
    }
    if frame {
        send_message(w.hwnd, wm::NCPAINT, 1, 0);
        if !exists(w.hwnd) {
            return None;
        }
    }
    let mut hdc = 0;
    let mut clip_box = gdi::GdiRect::default();
    if consume || erase_now {
        hdc = drawing::dc(w, true);
        let clip = drawing::visible_region(w, false)
            .and_then(|visible| RegionData::intersect(&region, &visible));
        let mut clip_type = 0;
        if let Some(clip) = clip.filter(|r| {
            hdc != 0 && dce::set_window_layout(w, hdc) && gdi::set_paint_clip(hdc, Some(r.clone()))
        }) {
            w.data().paint.sessions.push(clip);
            // WM_ERASEBKGND can alter the application clip. rcPaint is the
            // clip on entry, and a completely clipped DC needs no erase.
            clip_type = gdi::GetClipBox(hdc, &mut clip_box);
            if clip_type == 0 {
                pop_clip(w, hdc);
            }
        }
        if clip_type == 0 {
            // A failed clip intersection must not silently consume an update.
            let mut d = w.data();
            if consume {
                d.paint.dirty = RegionData::union(&d.paint.dirty, &region)
                    .or_else(|| client_region(&d))
                    .unwrap_or(region);
                d.paint.internal |= internal;
                d.paint.delayed_erase |= need_erase;
            }
            d.paint.erase |= erase_now;
            drop(d);
            sync_queue(w);
            if hdc != 0 {
                set_error(INVALID_HANDLE);
            }
            return None;
        }
        if erase_now && clip_type != 1 {
            need_erase = send_message(w.hwnd, wm::ERASEBKGND, hdc, 0) == 0;
            if !exists(w.hwnd) {
                return None;
            }
        }
        if !consume {
            pop_clip(w, hdc);
            let mut d = w.data();
            if !d.paint.dirty.rects.is_empty() {
                d.paint.delayed_erase = need_erase;
            }
        }
    }
    Some(Paint {
        region,
        hdc,
        erase: need_erase,
        internal,
        clip: RECT::new(clip_box.left, clip_box.top, clip_box.right, clip_box.bottom),
    })
}

pub unsafe extern "win64" fn GetUpdateRgn(hwnd: HWND, hrgn: usize, erase: BOOL) -> i32 {
    let Some(w) = require(hwnd as usize) else {
        return 0;
    };
    if gdi::snapshot_region(hrgn).is_none() {
        set_error(INVALID_HANDLE);
        return 0;
    }
    let Some(mut paint) = paint_region(&w, erase != 0, false) else {
        return 0;
    };
    if !mirror_for_window(&w, &mut paint.region, false) {
        return 0;
    }
    gdi::replace_region(hrgn, paint.region)
}

pub unsafe extern "win64" fn GetUpdateRect(hwnd: HWND, out: *mut RECT, erase: BOOL) -> BOOL {
    let Some(w) = require(hwnd as usize) else {
        return FALSE;
    };
    if !out.is_null() && !guest_buffer(out, 1, true) {
        return FALSE;
    }
    let Some(mut paint) = paint_region(&w, erase != 0, false) else {
        return FALSE;
    };
    if !out.is_null() {
        if !mirror_for_window(&w, &mut paint.region, false) {
            return FALSE;
        }
        let mut rc = bounds(&paint.region);
        if !paint.region.rects.is_empty() {
            let dc = gdi::window_dc(w.hwnd);
            // The region was already mirrored at the window boundary.
            let layout = gdi::SetLayout(dc, 0);
            if layout == u32::MAX {
                return FALSE;
            }
            let ok = gdi::DPtoLP(dc, std::ptr::addr_of_mut!(rc).cast::<gdi::POINT>(), 2);
            if gdi::SetLayout(dc, layout) == u32::MAX || ok == FALSE {
                return FALSE;
            }
        }
        // WM_NCPAINT or WM_ERASEBKGND may have released the output page.
        if !guest_buffer(out, 1, true) {
            return FALSE;
        }
        out.write_unaligned(rc);
    }
    let invalid = !w.data().paint.dirty.rects.is_empty();
    invalid as BOOL
}

pub unsafe extern "win64" fn ExcludeUpdateRgn(hdc: usize, hwnd: HWND) -> i32 {
    let Some(w) = require(hwnd as usize) else {
        return 0;
    };
    let mut dc = gdi::POINT::default();
    if gdi::GetDCOrgEx(hdc, &mut dc) == FALSE {
        set_error(INVALID_HANDLE);
        return 0;
    }
    let Some(origin) = client_origin_screen(w.hwnd) else {
        return 0;
    };
    let mut dirty = w.data().paint.dirty.clone();
    let offset = origin.x.checked_sub(dc.x).zip(origin.y.checked_sub(dc.y));
    if offset
        .and_then(|(x, y)| translate(&mut dirty, x, y))
        .is_none()
    {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    if gdi::GetLayout(hdc) & 1 != 0
        && !gdi::dc_layout_width(hdc)
            .is_some_and(|width| gdi::mirror_region(&mut dirty, width) != FALSE)
    {
        set_error(INVALID_HANDLE);
        return 0;
    }
    let tmp = gdi::alloc_region(dirty);
    let result = gdi::ExtSelectClipRgn(hdc, tmp, 4); // RGN_DIFF
    gdi::DeleteObject(tmp);
    result
}

pub unsafe extern "win64" fn BeginPaint(hwnd: HWND, out: *mut PAINTSTRUCT) -> usize {
    let Some(w) = require(hwnd as usize) else {
        return 0;
    };
    if !guest_buffer(out, 1, true) {
        return 0;
    }
    super::super::controls::paint_caret(w.hwnd, true);
    let Some(paint) = paint_region(&w, true, true) else {
        super::super::controls::paint_caret(w.hwnd, false);
        return 0;
    };
    if !guest_buffer(out, 1, true) {
        // A nested erase callback may invalidate the PAINTSTRUCT. Return
        // the unconsumed update to the queue and unwind our own clip level.
        pop_clip(&w, paint.hdc);
        {
            let mut d = w.data();
            d.paint.dirty = RegionData::union(&d.paint.dirty, &paint.region)
                .or_else(|| client_region(&d))
                .unwrap_or(paint.region);
            d.paint.internal |= paint.internal;
            d.paint.delayed_erase |= paint.erase;
        }
        sync_queue(&w);
        super::super::controls::paint_caret(w.hwnd, false);
        set_error(e::NOACCESS);
        return 0;
    }
    std::ptr::write_bytes(out.cast::<u8>(), 0, std::mem::size_of::<PAINTSTRUCT>());
    std::ptr::addr_of_mut!((*out).hdc).write_unaligned(paint.hdc);
    std::ptr::addr_of_mut!((*out).erase).write_unaligned(paint.erase as BOOL);
    std::ptr::addr_of_mut!((*out).rc_paint).write_unaligned(paint.clip);
    paint.hdc
}

pub unsafe extern "win64" fn EndPaint(hwnd: HWND, ps: *const PAINTSTRUCT) -> BOOL {
    let Some(w) = require(hwnd as usize) else {
        return FALSE;
    };
    if !guest_buffer(ps, 1, false) {
        return FALSE;
    }
    let hdc = std::ptr::addr_of!((*ps).hdc).read_unaligned();
    if gdi::dc_window_handle(hdc) != w.hwnd || gdi::is_outer_dc(hdc) || !pop_clip(&w, hdc) {
        set_error(INVALID_HANDLE);
        return FALSE;
    }
    super::super::controls::paint_caret(w.hwnd, false);
    TRUE
}
