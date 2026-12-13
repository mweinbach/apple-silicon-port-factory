// Adapted from Wine 12.0-rc2 dlls/winmm/{mci.c,winmm_res.rc} and
// include/mmsystem.h. Copyright 1994 Martin Ayotte, 1998-2000,2005
// Eric Pouech and the Wine project. SPDX-License-Identifier: LGPL-2.1-or-later
//! MCI system commands operate on the caller's wait policy and PlaySound,
//! independently of the device's private driver commands. See also
//! Microsoft Learn, MCI_BREAK command and break command.

use super::*;

pub(super) const BREAK_KEY: u32 = 0x100;
pub(super) const BREAK_HWND: u32 = 0x200;
const BREAK_OFF: u32 = 0x400;
pub(super) const SOUND_NAME: u32 = 0x100;

#[derive(Clone, Copy)]
struct BreakKey {
    key: u32,
    window: Option<usize>,
}

impl BreakKey {
    fn accepts(self, window: usize) -> bool {
        self.key != 0 && self.window.is_none_or(|required| window == required)
    }

    unsafe fn pressed(self) -> bool {
        if !self.accepts(input::GetActiveWindow() as usize) || input::GetAsyncKeyState(self.key as i32) & 1 == 0 {
            return false;
        }
        // Do not spin if the application already consumed the key message.
        let mut msg = MSG::default();
        message::PeekMessageW(&mut msg, self.window.unwrap_or(0) as HWND, 0x100, 0x109, message::PM_REMOVE);
        true
    }
}

#[derive(Clone, Copy)]
pub(super) struct Yield {
    proc: usize,
    data: u32,
    key: Option<BreakKey>,
}

impl Default for Yield {
    fn default() -> Self {
        Self { proc: default_yield as *const () as usize, data: 3, key: None } // VK_CANCEL
    }
}

impl Yield {
    pub(super) fn set_proc(&mut self, proc: usize, data: u32) {
        if proc == default_yield as *const () as usize {
            // A new packed data value replaces the previous default policy.
            self.key = None;
        }
        self.proc = proc;
        self.data = data;
    }

    unsafe fn dispatch(self, id: u32) -> u32 {
        let default = self.proc == default_yield as *const () as usize;
        let key = self.key.or_else(|| {
            // Legacy applications may restore the default callback with a
            // packed VK and 16-bit HWND. MCI_BREAK keeps the full HWND.
            if !default {
                return None;
            }
            let hwnd = (self.data >> 16) as usize;
            let active = input::GetActiveWindow() as usize;
            (hwnd == 0 || active & 0xffff == hwnd)
                .then_some(BreakKey { key: self.data & 0xffff, window: (hwnd != 0).then_some(active) })
        });
        if key.is_some_and(|k| k.pressed()) {
            return u32::MAX;
        }
        if !default && self.proc != 0 {
            return crate::call_guest8(self.proc, id as u64, self.data as u64, 0, 0, 0, 0, 0, 0) as u32;
        }
        pump_sent_messages();
        0
    }
}

fn snapshot(id: u32) -> Option<Yield> {
    DEVICES.lock().unwrap().find(id).map(|d| d.yield_state)
}

unsafe extern "win64" fn default_yield(id: u32, data: u32) -> u32 {
    let key = snapshot(id).filter(|s| s.data == data).and_then(|s| s.key);
    Yield { data, key, ..Yield::default() }.dispatch(id)
}

pub(super) unsafe fn get_yield(id: u32, data: *mut u32) -> usize {
    let Some(state) = snapshot(id).filter(|s| s.proc != 0) else { return 0 };
    if !data.is_null() && params::write_guest(data as usize, &state.data.to_le_bytes()).is_err() {
        return 0;
    }
    if state.proc == default_yield as *const () as usize {
        crate::register_native_va(state.proc as u64, state.proc);
    }
    state.proc
}

pub(super) unsafe fn driver_yield(id: u32) -> u32 {
    // The callback can replace itself or close the device.
    snapshot(id).unwrap_or(Yield { proc: 0, data: 0, key: None }).dispatch(id)
}

fn set_break(id: u32, key: Option<u32>, window: Option<usize>) -> MciResult<Reply> {
    if id == ALL {
        return Err(CANNOT_USE_ALL);
    }
    if key.is_some_and(|vk| !(1..=254).contains(&vk)) {
        return Err(OUT_OF_RANGE);
    }
    let owner = crate::teb::thread_id();
    let mut registry = DEVICES.lock().unwrap();
    let device = registry.find(id).ok_or(INVALID_ID)?;
    if owner != device.creator {
        return Err(INVALID_NAME);
    }
    let key = BreakKey { key: key.unwrap_or(0), window };
    device.yield_state.key = Some(key);
    // Do not overwrite an application's custom callback or opaque data.
    if device.yield_state.proc == default_yield as *const () as usize {
        device.yield_state.data = key.key | ((window.unwrap_or(0) as u32) << 16);
    }
    Ok(Reply::Empty)
}

pub(super) unsafe fn break_command(id: u32, flags: u32, p: &Params) -> MciResult<Reply> {
    if flags & !(BREAK_KEY | BREAK_HWND | BREAK_OFF) != 0 {
        return Err(BAD_KEYWORD);
    }
    if flags == BREAK_OFF {
        return set_break(id, None, None);
    }
    if flags & BREAK_OFF != 0 {
        return Err(INCOMPATIBLE);
    }
    if flags & BREAK_KEY == 0 {
        return Err(MISSING_PARAMETER);
    }
    set_break(id, Some(p.read(8)), (flags & BREAK_HWND != 0).then(|| p.read(12)))
}

pub(super) fn break_text(id: u32, args: &[&str]) -> MciResult<Reply> {
    if id == 0 {
        return Err(INVALID_NAME);
    }
    match args {
        ["off"] => set_break(id, None, None),
        ["on", vk] => set_break(id, Some(dword(vk)?), None),
        ["on"] => Err(BAD_INTEGER),
        [] => Err(MISSING_PARAMETER),
        ["on" | "off", ..] => Err(INCOMPATIBLE),
        _ => Err(BAD_KEYWORD),
    }
}

type Submit = unsafe extern "win64" fn(*const u16, HMODULE, u32) -> BOOL;

unsafe fn sound(name: Option<&str>, wait: bool, submit: Submit) -> MciResult<Reply> {
    const SND_ASYNC: u32 = 1;
    const SND_ALIAS: u32 = 0x10000;
    const SND_ALIAS_ID: u32 = 0x110000;
    const DEFAULT_ALIAS: usize = u16::from_le_bytes(*b"SD") as usize;
    let mode = if wait { 0 } else { SND_ASYNC };
    let success = match name {
        Some("") => return Err(INVALID_NAME),
        Some(alias) => submit(to_wide_z(alias).as_ptr(), null_mut(), SND_ALIAS | mode),
        None => submit(DEFAULT_ALIAS as *const u16, null_mut(), SND_ALIAS_ID | mode),
    };
    if success == FALSE {
        return Err(HARDWARE);
    }
    Ok(Reply::Empty)
}

pub(super) unsafe fn sound_command(
    flags: u32,
    p: &Params,
    enc: Encoding,
    wait: bool,
    submit: Submit,
) -> MciResult<Reply> {
    let name = match flags {
        0 => None,
        SOUND_NAME => Some(enc.read(p.read(8))?),
        _ => return Err(BAD_KEYWORD),
    };
    sound(name.as_deref(), wait, submit)
}

pub(super) unsafe fn sound_text(args: &[&str], hwnd: HWND, submit: Submit) -> MciResult<()> {
    let mut flags = 0;
    let mut name = None;
    for &arg in args {
        if arg.eq_ignore_ascii_case("notify") {
            flag(&mut flags, NOTIFY)?;
        } else if arg.eq_ignore_ascii_case("wait") {
            flag(&mut flags, WAIT)?;
        } else if flags == 0 && name.is_none() {
            name = Some(arg);
        } else {
            return Err(BAD_KEYWORD);
        }
    }
    let reply = sound(name, flags & WAIT != 0, submit)?;
    if flags & NOTIFY != 0 {
        // Wine notifies when PlaySound accepts the synchronous or async
        // request. A sound alias has no MCI device of its own.
        reply.notify(0, hwnd, true);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{next_notification, ok, SERIAL};
    use super::*;

    #[test]
    fn break_keys_are_per_device_and_retain_full_window_identity() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let id = ok("open waveaudio alias interrupts").parse::<u32>().unwrap();
        let other = ok("open waveaudio alias second").parse::<u32>().unwrap();
        unsafe {
            let mut raw = [0xcdu8; 22];
            let p = Params(raw.as_mut_ptr().add(1));
            p.write(0, 0usize);
            let hwnd = 0x2_0000_4321usize;
            p.write(8, 113u32);
            p.write(12, hwnd);
            let flags = BREAK_KEY | BREAK_HWND | NOTIFY;
            assert_eq!(mciSendCommandW(id, BREAK, flags as usize, p.0 as usize), 0);
            assert_eq!(next_notification(id), Some(1));
            let key = snapshot(id).unwrap().key.unwrap();
            assert!(key.accepts(hwnd));
            assert!(!key.accepts(0x4321));
            assert_eq!((raw[0], raw[21]), (0xcd, 0xcd));
            let mut data = 0;
            let proc = mciGetYieldProc(id, &mut data);
            assert_eq!(data, 0x4321_0071);
            assert_eq!(mciGetYieldProc(other, &mut data), proc);
            assert_eq!(data, 3);

            assert_eq!(mciSendCommandA(id, BREAK, 0, 0), NULL_BLOCK);
            assert_eq!(mciSendCommandW(id, BREAK, 0, p.0 as usize), MISSING_PARAMETER);
            assert_eq!(mciSendCommandW(id, BREAK, (BREAK_KEY | BREAK_OFF) as usize, p.0 as usize), INCOMPATIBLE);
            assert!(matches!(break_text(id, &["on", "256"]), Err(OUT_OF_RANGE)));
            assert!(matches!(break_text(id, &["on"]), Err(BAD_INTEGER)));
            assert!(matches!(break_text(ALL, &["off"]), Err(CANNOT_USE_ALL)));
            assert!(matches!(break_text(0, &["off"]), Err(INVALID_NAME)));
            ok("break interrupts off");
            assert_eq!(mciGetYieldProc(id, &mut data), proc);
            assert_eq!(data, 0);
            assert!(!snapshot(id).unwrap().key.unwrap().accepts(0));
            ok("break interrupts on 27 notify");
            assert_eq!(next_notification(id), Some(1));
            assert_eq!(mciGetYieldProc(id, &mut data), proc);
            assert_eq!(data, 27);
            unsafe extern "win64" fn custom(_: u32, data: u32) -> u32 {
                data
            }
            assert_eq!(mciSetYieldProc(id, custom as *const () as usize, 0x8765_4321), TRUE);
            ok("break interrupts off");
            assert_eq!(mciDriverYield(id), 0x8765_4321);
            assert_eq!(next_notification(id), None);
        }
        ok("close interrupts");
        ok("close second");
    }

    #[test]
    fn sound_alias_selection_and_acceptance_notification_use_playsound_contract() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // No audio or external configuration in this fixture.
        unsafe extern "win64" fn submit(name: *const u16, module: HMODULE, flags: u32) -> BOOL {
            if !module.is_null() {
                return FALSE;
            }
            match flags {
                0x110001 => (name as usize == 0x4453) as BOOL,
                0x10000 if name as usize > u16::MAX as usize => (crate::strings::from_wide(name) == "Test Δ") as BOOL,
                _ => FALSE,
            }
        }
        unsafe {
            assert_eq!(sound_text(&[], null_mut(), submit), Ok(()));
            assert_eq!(sound_text(&["Test Δ", "notify", "wait"], null_mut(), submit), Ok(()));
            assert_eq!(next_notification(0), Some(1));
            assert_eq!(sound_text(&["missing", "notify", "wait"], null_mut(), submit), Err(HARDWARE));
            assert_eq!(sound_text(&["missing", "notify", "notify"], null_mut(), submit), Err(DUPLICATE_FLAGS));
            assert_eq!(sound_text(&["alias", "extra"], null_mut(), submit), Err(BAD_KEYWORD));

            let mut raw = [0xcdu8; 18];
            let p = Params(raw.as_mut_ptr().add(1));
            p.write(8, "Test Δ\0".as_ptr());
            assert!(matches!(sound_command(SOUND_NAME, &p, Encoding::Ansi, true, submit), Ok(Reply::Empty)));
            let name = to_wide_z("Test Δ");
            p.write(8, name.as_ptr());
            assert!(matches!(sound_command(SOUND_NAME, &p, Encoding::Wide, true, submit), Ok(Reply::Empty)));
            p.write(8, usize::MAX);
            assert_eq!(mciSendCommandW(0, SOUND, SOUND_NAME as usize, p.0 as usize), NULL_BLOCK);
            assert_eq!(mciSendCommandA(0, SOUND, SOUND_NAME as usize, 0), NULL_BLOCK);
            assert_eq!((raw[0], raw[17]), (0xcd, 0xcd));
            assert_eq!(next_notification(0), None);
        }
    }
}
