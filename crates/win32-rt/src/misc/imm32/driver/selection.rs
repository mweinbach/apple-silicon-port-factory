//! Per-HIMC driver selection and keystrokes. See ../driver.rs for Wine
//! references and licensing. Driver-private HIMCC blocks are cached with
//! the logical layout, while composition, candidate and message buffers
//! belong to the HIMC across layout switches.

use super::*;
use crate::user32::input;
const VK_PROCESSKEY: u32 = 0xe5;

pub(in crate::misc::imm32) struct Selection {
    layout: usize,
    ime: Option<Arc<Provider>>,
    saved: HashMap<usize, InputContext>,
    pub(in crate::misc::imm32) switching: bool,
    key: u32,
    key_window: usize,
    key_revision: u64,
}

impl Default for Selection {
    fn default() -> Self {
        Self {
            layout: DEFAULT_LAYOUT,
            ime: None,
            saved: HashMap::new(),
            switching: false,
            key: VK_PROCESSKEY,
            key_window: 0,
            key_revision: 0,
        }
    }
}

impl Selection {
    pub(in crate::misc::imm32) fn layout(&self) -> usize { self.layout }
    pub(in crate::misc::imm32) fn is_wide(&self) -> bool {
        self.ime.as_ref().is_none_or(|ime| ime.wide())
    }

    pub(in crate::misc::imm32) fn external(&self) -> bool {
        self.ime.is_some()
    }

    // The same HIMC may serve multiple windows. A temporary disablement
    // cancels that window's pending key only. A revision also invalidates
    // results still being computed in a reentrant guest IME callback.
    fn begin_key(&mut self, window: usize) -> u64 {
        self.key = VK_PROCESSKEY;
        self.key_window = window;
        self.key_revision = self.key_revision.wrapping_add(1);
        self.key_revision
    }

    pub(in crate::misc::imm32) fn cancel_key(&mut self, window: usize) {
        if self.key_window == window {
            self.begin_key(0);
        }
    }

    fn prepare(&mut self, next: usize, private: usize) -> bool {
        if self.saved.contains_key(&next) {
            return true;
        }
        let Some(block) = blocks::create(private, false) else {
            return false;
        };
        let mut fresh: InputContext = unsafe { std::mem::zeroed() };
        fresh.private = block;
        for slot in &mut fresh.candidates {
            slot[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        }
        self.saved.insert(next, fresh);
        true
    }

    fn swap(
        &mut self,
        ctx: &mut InputContext,
        next: usize,
        provider: Option<Arc<Provider>>,
    ) -> bool {
        let Some(mut restore) = self.saved.remove(&next) else {
            return false;
        };
        restore.hwnd = ctx.hwnd;
        restore.comp_str = ctx.comp_str;
        restore.cand_info = ctx.cand_info;
        restore.guideline = ctx.guideline;
        restore.messages = ctx.messages;
        restore.message_count = ctx.message_count;
        self.saved.insert(self.layout, *ctx);
        *ctx = restore;
        self.layout = next;
        self.ime = provider;
        self.begin_key(0);
        true
    }

    pub(in crate::misc::imm32) fn discard(&mut self, active: &InputContext) {
        // ImmLockIMC gives the guest writable fields. A block may
        // therefore appear in more than one active or saved slot. Once
        // freed, its movable handle can immediately be reused elsewhere.
        let mut seen = HashSet::new();
        let saved = self.saved.drain().map(|(_, ctx)| ctx.private);
        for handle in saved.chain([
            active.comp_str,
            active.cand_info,
            active.guideline,
            active.messages,
            active.private,
        ]) {
            if handle != 0 && seen.insert(handle) {
                unsafe { ImmDestroyIMCC(handle as HANDLE) };
            }
        }
    }
}

pub(super) fn forget(hkl: usize) {
    let Some(lock) = STATE.get() else {
        return;
    };
    let mut contexts = crate::thread::defer_lock(lock);
    for ctx in contexts.contexts.values_mut() {
        if let Some(saved) = ctx.selection.saved.remove(&hkl) {
            let input = unsafe { ctx.input.get().read_unaligned() };
            if ![
                0,
                input.private,
                input.comp_str,
                input.cand_info,
                input.guideline,
                input.messages,
            ]
            .contains(&saved.private)
                && !ctx
                    .selection
                    .saved
                    .values()
                    .any(|v| v.private == saved.private)
            {
                unsafe {
                    ImmDestroyIMCC(saved.private as HANDLE);
                }
            }
        }
    }
}

fn with_owned<T>(himc: usize, run: impl FnOnce(&mut ImeContext) -> T) -> Option<T> {
    let tid = crate::teb::thread_id();
    let mut st = crate::thread::defer_lock(state());
    let ctx = st.contexts.get_mut(&himc)?;
    (ctx.owner == tid).then(|| run(ctx))
}

unsafe fn change(himc: usize, target: usize, provider: Option<&Arc<Provider>>) -> bool {
    let new_size = provider.map_or(16, |p| p.info[0] as usize);
    let Some(planned) = with_owned(himc, |ctx| {
        if ctx.selection.layout == target {
            return Ok(None);
        }
        if ctx.selection.switching
            || ctx.locks.get() != 0
            || !ctx.selection.prepare(target, new_size)
        {
            return Err(());
        }
        ctx.selection.switching = true;
        Ok(Some((ctx.selection.layout, ctx.selection.ime.clone())))
    }) else {
        return false;
    };
    let (previous, old) = match planned {
        Ok(Some(value)) => value,
        Ok(None) => return true,
        Err(()) => return false,
    };
    let select = |ime: &Arc<Provider>, enable: bool| {
        ime.call(Api::Select, [himc, enable as usize, 0, 0, 0, 0]) as BOOL != FALSE
    };
    let release = || {
        with_owned(himc, |ctx| ctx.selection.switching = false);
    };
    if old.as_ref().is_some_and(|ime| !select(ime, false)) {
        release();
        return false;
    }
    let install = |hkl, ptr| {
        with_owned(himc, |ctx| {
            // The address seen by ImmLockIMC is stable. No Rust borrow
            // of this guest-editable INPUTCONTEXT crosses either callback.
            let mut input = ctx.input.get().read_unaligned();
            let ok = ctx.selection.swap(&mut input, hkl, ptr);
            ctx.input.get().write_unaligned(input);
            ok
        }) == Some(true)
    };
    let installed = install(target, provider.cloned());
    let ok = installed && provider.is_none_or(|ime| select(ime, true));
    if !ok {
        if installed {
            install(previous, old.clone());
        }
        if let Some(ime) = &old {
            select(ime, true);
        }
    }
    release();
    ok
}

pub(in crate::misc::imm32) unsafe fn unselect(himc: usize) -> bool {
    change(himc, DEFAULT_LAYOUT, None)
}

/// Already active when the context was created, or a context introduced
/// by a reentrant callback during a layout switch.
pub(in crate::misc::imm32) unsafe fn ensure(himc: usize) -> bool {
    let target = input::GetKeyboardLayout(0);
    let Some((current, busy)) =
        with_owned(himc, |ctx| (ctx.selection.layout, ctx.selection.switching))
    else {
        return false;
    };
    if target == current || busy {
        return true;
    }
    if target == DEFAULT_LAYOUT {
        return unselect(himc);
    }
    let Some(provider) = acquire(target) else {
        return false;
    };
    change(himc, target, Some(&provider))
}

pub(crate) unsafe fn switch_layout(previous: usize, next: usize) -> bool {
    let provider = if next == DEFAULT_LAYOUT {
        None
    } else {
        let Some(ime) = acquire(next) else {
            return false;
        };
        Some(ime)
    };
    let old = if previous == DEFAULT_LAYOUT {
        None
    } else {
        acquire(previous)
    };
    if previous != DEFAULT_LAYOUT && old.is_none() {
        return false;
    }
    let handles = context_handles(crate::teb::thread_id());
    for (i, &himc) in handles.iter().enumerate() {
        if !change(himc, next, provider.as_ref()) {
            for &prior in handles[..i].iter().rev() {
                if !change(prior, previous, old.as_ref()) {
                    log::warn!("ImmActivateLayout: an IME rejected rollback of an earlier context");
                }
            }
            return false;
        }
    }
    true
}

pub(super) unsafe fn selected(himc: usize) -> Option<Arc<Provider>> {
    if !ensure(himc) {
        return None;
    }
    with_owned(himc, |ctx| {
        (!ctx.selection.switching)
            .then(|| ctx.selection.ime.clone())
            .flatten()
    })
    .flatten()
}

pub unsafe extern "win64" fn ImmActivateLayout(hkl: usize) -> BOOL {
    (hkl != 0
        && (key(hkl) == Some(input::GetKeyboardLayout(0))
            || input::ActivateKeyboardLayout(hkl, 0) != 0)) as BOOL
}

pub(in crate::misc::imm32) unsafe fn active(himc: usize, activate: BOOL) -> BOOL {
    let Some(ime) = selected(himc) else {
        return FALSE;
    };
    ime.call(Api::Active, [himc, activate as usize, 0, 0, 0, 0]) as BOOL
}

pub(in crate::misc::imm32) unsafe fn notify(
    himc: usize,
    action: u32,
    index: u32,
    value: u32,
) -> BOOL {
    let Some(ime) = selected(himc) else {
        return FALSE;
    };
    ime.call(
        Api::Notify,
        [himc, action as usize, index as usize, value as usize, 0, 0],
    ) as BOOL
}

pub(in crate::misc::imm32) unsafe fn virtual_key(hwnd: HWND) -> u32 {
    if hwnd.is_null() || input::GetKeyboardLayout(0) == DEFAULT_LAYOUT || legacy_paused(hwnd) {
        return VK_PROCESSKEY;
    }
    let himc = window_input_context(hwnd);
    with_owned(himc, |ctx| ctx.selection.key).unwrap_or(VK_PROCESSKEY)
}

pub unsafe extern "win64" fn ImmProcessKey(
    hwnd: HWND,
    hkl: usize,
    vkey: u32,
    lparam: isize,
    _reserved: u32,
) -> BOOL {
    if hkl == DEFAULT_LAYOUT
        || key(hkl) != Some(input::GetKeyboardLayout(0))
        || vkey > 255
        || vkey == VK_PROCESSKEY
        || legacy_paused(hwnd)
    {
        return FALSE;
    }
    let himc = window_input_context(hwnd);
    let Some(ime) = selected(himc) else {
        return FALSE;
    };
    let mut keyboard = [0u8; 256];
    if input::GetKeyboardState(keyboard.as_mut_ptr()) == FALSE {
        return FALSE;
    }
    if legacy_paused(hwnd) || window_input_context(hwnd) != himc {
        return FALSE;
    }
    let Some(revision) = with_owned(himc, |ctx| ctx.selection.begin_key(hwnd as usize)) else {
        return FALSE;
    };
    let accepted = ime.call(
        Api::ProcessKey,
        [
            himc,
            vkey as usize,
            lparam as usize,
            keyboard.as_ptr() as usize,
            0,
            0,
        ],
    ) as BOOL
        != FALSE;
    if window_input_context(hwnd) != himc || legacy_paused(hwnd) {
        return FALSE;
    }
    with_owned(himc, |ctx| {
        if ctx.selection.key_revision != revision
            || !ctx
                .selection
                .ime
                .as_ref()
                .is_some_and(|v| Arc::ptr_eq(v, &ime))
        {
            return FALSE;
        }
        ctx.selection.key = if accepted { vkey } else { VK_PROCESSKEY };
        accepted as BOOL
    })
    .unwrap_or(FALSE)
}

#[derive(Copy, Clone, Default)]
#[repr(C)]
struct TransMsg {
    message: u32,
    _padding: u32,
    wp: usize,
    lp: isize,
}

#[repr(C)]
struct TransList {
    count: u32,
    _padding: u32,
    messages: [TransMsg; 10],
}
const _: () = assert!(std::mem::size_of::<TransList>() == 248);

pub unsafe extern "win64" fn ImmTranslateMessage(
    hwnd: HWND,
    msg: u32,
    _wp: usize,
    lp: isize,
) -> BOOL {
    if !matches!(msg, 0x100 | 0x101)
        || input::GetKeyboardLayout(0) == DEFAULT_LAYOUT
        || legacy_paused(hwnd)
    {
        return FALSE;
    }
    let himc = window_input_context(hwnd);
    let Some(ime) = selected(himc) else {
        return FALSE;
    };
    let Some((mut vk, revision)) = with_owned(himc, |ctx| {
        (
            std::mem::replace(&mut ctx.selection.key, VK_PROCESSKEY),
            ctx.selection.key_revision,
        )
    }) else {
        return FALSE;
    };
    if vk == VK_PROCESSKEY {
        return FALSE;
    }
    let mut keyboard = [0u8; 256];
    if input::GetKeyboardState(keyboard.as_mut_ptr()) == FALSE {
        return FALSE;
    }
    let scan = (lp as u32 >> 16) & 0xffff;
    if ime.info[1] & 2 != 0 {
        // IME_PROP_KBD_CHAR_FIRST
        let mut c = 0u16;
        if ime.wide() {
            input::ToUnicodeEx(
                vk,
                scan,
                keyboard.as_ptr(),
                &mut c,
                1,
                0,
                input::GetKeyboardLayout(0),
            );
        } else {
            input::ToAscii(vk, scan, keyboard.as_ptr(), &mut c, 0);
        }
        vk |= u32::from(c) << 16;
    }
    let mut list = TransList {
        count: 10,
        _padding: 0,
        messages: [TransMsg::default(); 10],
    };
    let count = ime.call(
        Api::ToAscii,
        [
            vk as usize,
            scan as usize,
            keyboard.as_ptr() as usize,
            &mut list as *mut _ as usize,
            0,
            himc,
        ],
    ) as u32 as usize;
    if count == 0
        || count >= list.messages.len()
        || window_input_context(hwnd) != himc
        || legacy_paused(hwnd)
        || with_owned(himc, |ctx| ctx.selection.key_revision) != Some(revision)
    {
        return FALSE;
    }
    for item in &list.messages[..count] {
        if message::PostMessageW(hwnd, item.message, item.wp, item.lp) == FALSE {
            return FALSE;
        }
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paused_or_detached_window_retires_its_own_pending_key() {
        let mut selected = Selection::default();
        let revision = selected.begin_key(17);
        selected.key = u32::from(b'X');
        selected.cancel_key(18);
        assert_eq!(
            (selected.key, selected.key_revision),
            (u32::from(b'X'), revision)
        );
        selected.cancel_key(17);
        assert_eq!(selected.key, VK_PROCESSKEY);
        assert_ne!(selected.key_revision, revision);
        let nested = selected.begin_key(17);
        selected.begin_key(18);
        assert_ne!(selected.key_revision, nested);
    }

    #[test]
    fn guest_aliased_context_blocks_are_released_once() {
        let mut ctx = ImeContext::new(crate::teb::thread_id(), 0).unwrap();
        let active = ctx.input.get_mut();
        let shared = active.guideline;
        unsafe {
            assert!(ImmDestroyIMCC(active.messages as HANDLE).is_null());
            active.messages = shared;
            let mut saved = *active;
            saved.private = shared;
            ctx.selection.saved.insert(0xe021_0411, saved);
            crate::teb::set_last_error(0);
            drop(ctx);
            assert_ne!(
                crate::teb::last_error(),
                crate::types::err::ERROR_INVALID_HANDLE
            );
            assert!(ImmLockIMCC(shared as HANDLE).is_null());
        }
    }

    #[test]
    fn private_block_and_context_settings_follow_layout_not_window() {
        let mut ctx = ImeContext::new(crate::teb::thread_id(), 0).unwrap();
        let mut active = unsafe { ctx.input.get().read_unaligned() };
        let first = active.private;
        active.open = TRUE;
        active.conversion = 9;
        active.hwnd = 0x1234;
        let layout = 0xe0030411;
        assert!(ctx.selection.prepare(layout, 80));
        assert!(ctx.selection.swap(&mut active, layout, None));
        assert_eq!(active.hwnd, 0x1234);
        assert_eq!(active.open, FALSE);
        let second = active.private;
        assert_ne!(first, second);
        assert!(unsafe { ImmGetIMCCSize(second as HANDLE) } >= 80);
        active.hwnd = 0x5678;
        active.conversion = 0xaa;
        assert!(ctx.selection.swap(&mut active, DEFAULT_LAYOUT, None));
        assert_eq!(
            (active.private, active.open, active.conversion, active.hwnd),
            (first, TRUE, 9, 0x5678)
        );
        assert!(ctx.selection.swap(&mut active, layout, None));
        assert_eq!((active.private, active.conversion), (second, 0xaa));
        unsafe {
            ctx.input.get().write_unaligned(active);
        }
        drop(ctx);
        assert_eq!(unsafe { ImmGetIMCCSize(first as HANDLE) }, 0);
        assert_eq!(unsafe { ImmGetIMCCSize(second as HANDLE) }, 0);
    }
}
