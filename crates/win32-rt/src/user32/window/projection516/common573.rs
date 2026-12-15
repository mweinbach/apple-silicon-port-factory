//! Win11 AMD64 tagCOMMON_CLS. user32 26100.712 _GetClassLongPtr
//! (3bf30, tables ab822/ae182) rebases tagWND+80, reads the class
//! fields below and indexes class-extra bytes at +58. Cursor and large
//! icon lookups go through NtUserGetClassIcoCur, not this record.
use super::*;
use std::sync::Weak;

const EXTRA: usize = 0x58;

pub(super) struct CommonClass {
    pub(super) registration: Weak<Class>,
    pub(super) offset: usize,
    mirror: [u8; SLOT_STRIDE],
}

pub(super) fn supports(c: &Class, desktop: u64) -> bool {
    !c.system
        && c.desktop_id == Some(desktop)
        && (c.cls_extra as usize) <= SLOT_STRIDE - EXTRA
        && (c.unicode || c.name.is_ascii())
        && c.menu_name.load(Ordering::Acquire) <= u16::MAX as usize
}

impl ProjectionRegion {
    pub(super) fn attach(&mut self, desktop: u64, teb: *mut u8) -> Option<usize> {
        if self.invalidated
            || !self
                .owner
                .matches_readonly(DESKTOP_INFO, &desktop.to_le_bytes())
        {
            self.invalidated = true;
            return None;
        }
        let base = self.owner.base();
        unsafe {
            crate::teb::set_field(teb, crate::teb::off::WIN32_DESKTOP_BASE, base);
            crate::teb::set_field(
                teb,
                crate::teb::off::WIN32_DESKTOP_INFO,
                base + DESKTOP_INFO,
            );
        }
        Some(base)
    }

    pub(super) fn class_offset(&mut self, c: &Arc<Class>, extra: &[u8]) -> Option<usize> {
        if let Some(record) = self.classes.get(&c.atom) {
            if record.registration.as_ptr() != Arc::as_ptr(c)
                || !self.owner.matches_readonly(record.offset, &record.mirror)
            {
                self.invalidated = true;
                return None;
            }
            return Some(record.offset);
        }
        if self.next_slot > MAX_SLOTS {
            return None;
        }
        let offset = self.next_slot * SLOT_STRIDE;
        self.classes.try_reserve(1).ok()?;
        if !self.ensure_committed(offset) {
            return None;
        }
        let mut mirror = [0u8; SLOT_STRIDE];
        // Unversioned registrations have the same lookup and public atom.
        mirror[..2].copy_from_slice(&c.atom.to_le_bytes());
        mirror[2..4].copy_from_slice(&c.atom.to_le_bytes());
        if !c.unicode {
            mirror[6] = 2;
        }
        mirror[8..12].copy_from_slice(&c.style.load(Ordering::Acquire).to_le_bytes());
        mirror[12..16].copy_from_slice(&c.cls_extra.to_le_bytes());
        for (at, field) in [
            (0x20, &c.wndproc),
            (0x28, &c.menu_name),
            (0x38, &c.icon_sm),
            (0x40, &c.instance),
            (0x48, &c.background),
        ] {
            mirror[at..at + 8].copy_from_slice(&field.load(Ordering::Acquire).to_le_bytes());
        }
        mirror[0x50..0x54].copy_from_slice(&c.wnd_extra.to_le_bytes());
        mirror[EXTRA..EXTRA + extra.len()].copy_from_slice(extra);
        // InternalRegisterClassEx (136034) stores the ANSI name as a
        // desktop-relative offset. Keep the copy after the class bytes.
        let name_at = EXTRA + extra.len();
        if c.name.is_ascii() && name_at + c.name.len() < SLOT_STRIDE {
            mirror[0x30..0x38].copy_from_slice(&(offset + name_at).to_le_bytes());
            mirror[name_at..name_at + c.name.len()].copy_from_slice(c.name.as_bytes());
        }
        if !self.owner.publish_readonly(offset, &mirror) {
            self.invalidated = true;
            return None;
        }
        self.next_slot += 1;
        self.classes.insert(
            c.atom,
            CommonClass {
                registration: Arc::downgrade(c),
                offset,
                mirror,
            },
        );
        // A window may already have a menu-only class prefix. Link all
        // such windows to this registration, including across threads.
        for i in 0..self.slots.len() {
            let slot = &self.slots[i];
            if slot.live
                && slot.snapshot.class_key == Arc::as_ptr(c) as usize
                && (!self.verify_slot_live(i) || !self.refresh(i))
            {
                return None;
            }
        }
        Some(offset)
    }

    pub(super) fn update_class(&mut self, c: &Arc<Class>, at: usize, bytes: &[u8]) {
        let Some(record) = self.classes.get_mut(&c.atom) else {
            return;
        };
        if self.invalidated || record.registration.as_ptr() != Arc::as_ptr(c) {
            return;
        }
        if !self.owner.matches_readonly(record.offset, &record.mirror)
            || !self.owner.publish_readonly(record.offset + at, bytes)
        {
            self.invalidated = true;
            return;
        }
        record.mirror[at..at + bytes.len()].copy_from_slice(bytes);
    }
}

pub(in crate::user32) fn project_class(
    c: &Arc<Class>,
    instance: usize,
    desktop: u64,
    teb: *mut u8,
) -> Result<usize, u32> {
    let extra = c.extra.lock().unwrap();
    let mut state = crate::thread::defer_lock(&PROJECTION);
    if c.desktop_id != Some(desktop)
        || (!c.global
            && instance != 0
            && (c.instance.load(Ordering::Acquire) ^ instance) & 0xffff0000 != 0)
    {
        return Err(e::CLASS_DOES_NOT_EXIST);
    }
    if !supports(c, desktop) {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if state.region.is_none() {
        state.region = ProjectionRegion::new(desktop);
    }
    let region = state.region.as_mut().ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
    let base = region.attach(desktop, teb).ok_or(err::ERROR_NOACCESS)?;
    let offset = region
        .class_offset(c, &extra)
        .ok_or(if region.invalidated {
            err::ERROR_NOACCESS
        } else {
            err::ERROR_NOT_ENOUGH_MEMORY
        })?;
    PROJECTION_ACTIVE.store(true, Ordering::Release);
    Ok(base + offset)
}

pub(in crate::user32) fn retire_class(c: &Arc<Class>) {
    let mut state = crate::thread::defer_lock(&PROJECTION);
    retire(state.region.as_mut(), c);
}

fn retire(region: Option<&mut ProjectionRegion>, c: &Arc<Class>) {
    let Some(region) = region else { return };
    if !region
        .classes
        .get(&c.atom)
        .is_some_and(|r| r.registration.as_ptr() == Arc::as_ptr(c))
    {
        return;
    }
    if let Some(record) = region.classes.remove(&c.atom) {
        if !region.owner.matches_readonly(record.offset, &record.mirror)
            || !region
                .owner
                .publish_readonly(record.offset, &[0; SLOT_STRIDE])
        {
            region.invalidated = true;
        }
    }
}

// The caller holds both tables. Serialize the selector check with
// SetClassLongPtr(GCLP_HMODULE), even for not-yet-projected classes.
pub(in crate::user32) fn unload_unused(
    classes: &mut Vec<Arc<Class>>,
    selector: u16,
    in_use: impl Fn(&Arc<Class>) -> bool,
) -> bool {
    let mut state = crate::thread::defer_lock(&PROJECTION);
    let selected =
        |c: &Arc<Class>| !c.system && (c.instance.load(Ordering::Acquire) >> 16) as u16 == selector;
    if classes.iter().any(|c| selected(c) && in_use(c)) {
        return false;
    }
    classes.retain(|c| {
        if !selected(c) {
            return true;
        }
        retire(state.region.as_mut(), c);
        false
    });
    true
}

pub(in crate::user32::window) fn set_class_field(
    c: &Arc<Class>,
    index: i32,
    value: usize,
) -> usize {
    let (offset, field) = match index {
        GCLP_WNDPROC => (0x20, &c.wndproc),
        GCLP_MENUNAME => (0x28, &c.menu_name),
        GCLP_HICONSM => (0x38, &c.icon_sm),
        GCLP_HMODULE => (0x40, &c.instance),
        GCLP_HBRBACKGROUND => (0x48, &c.background),
        _ => unreachable!(),
    };
    let mut state = crate::thread::defer_lock(&PROJECTION);
    let previous = field.swap(value, Ordering::AcqRel);
    if let Some(region) = state.region.as_mut() {
        // String menus require a pair of owned A/W copies. Don't publish
        // a borrowed string as though it were a desktop allocation.
        let projected = if index == GCLP_MENUNAME && value > u16::MAX as usize {
            0
        } else {
            value
        };
        region.update_class(c, offset, &projected.to_le_bytes());
    }
    previous
}

pub(in crate::user32::window) fn sync_class_extra(c: &Arc<Class>, offset: usize, bytes: &[u8]) {
    let mut state = crate::thread::defer_lock(&PROJECTION);
    if let Some(region) = state.region.as_mut() {
        region.update_class(c, EXTRA + offset, bytes);
    }
}
