//! Guest IME bindings and cross-DLL lookups. IDs and modifier masks come
//! from Wine 12 include/imm.h. The NtUserSetImeHotKey action numbers
//! follow the ReactOS undocuser.h enumeration.

use super::*;
use crate::user32::{guest, input};
use std::sync::atomic::AtomicBool;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Binding {
    id: u32,
    modifiers: u32,
    key: u32,
    layout: usize,
}

static BINDINGS: Mutex<Vec<Binding>> = Mutex::new(Vec::new());
static ENABLED: AtomicBool = AtomicBool::new(false);

fn language_group(id: u32) -> u16 {
    match id {
        0x10..=0x2f => 0x0804,
        0x30..=0x4f => 0x0411,
        0x50..=0x6f => 0x0412,
        0x70..=0x8f => 0x0404,
        _ => 0,
    }
}

pub(crate) unsafe fn set_ime_hot_key(
    id: u32,
    modifiers: u32,
    key: u32,
    layout: usize,
    action: u32,
) -> BOOL {
    let mut list = crate::thread::defer_lock(&BINDINGS);
    match action {
        1 => {
            let Some(index) = list.iter().position(|b| b.id == id) else {
                return FALSE;
            };
            list.remove(index);
        }
        2 => {
            if key == 0 || key > 255 || key == 0xe7 || language_group(id) == 0x0412 {
                return FALSE;
            }
            let value = Binding {
                id,
                modifiers,
                key,
                layout,
            };
            list.retain(|entry| {
                entry.id != id
                    && !(entry.key == key
                        && entry.modifiers == modifiers
                        && language_group(entry.id) == language_group(id))
            });
            list.push(value);
        }
        3 => list.clear(),
        _ => {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    }
    ENABLED.store(!list.is_empty(), Ordering::Release);
    TRUE
}

pub unsafe extern "win64" fn ImmGetHotKey(
    id: u32,
    modifiers: *mut u32,
    key: *mut u32,
    layout: *mut usize,
) -> BOOL {
    if modifiers.is_null() || key.is_null() {
        return FALSE;
    }
    let Some(value) = crate::thread::defer_lock(&BINDINGS)
        .iter()
        .find(|b| b.id == id)
        .copied()
    else {
        return FALSE;
    };
    if !guest::valid(modifiers as usize, 4, true)
        || !guest::valid(key as usize, 4, true)
        || (!layout.is_null() && !guest::valid(layout as usize, 8, true))
    {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    modifiers.write_unaligned(value.modifiers);
    key.write_unaligned(value.key);
    if !layout.is_null() {
        layout.write_unaligned(value.layout);
    }
    TRUE
}

impl Binding {
    fn matches(self, state: &[u8; 256], up: bool) -> bool {
        if (self.modifiers & 0x800 != 0) != up {
            return false;
        }
        if self.modifiers & 0x400 != 0 {
            return true;
        }
        let down = |index: usize| state[index] & 0x80 != 0;
        for (bit, vk, lvk, rvk) in [
            (1, 0x12, 0xa4, 0xa5),
            (2, 0x11, 0xa2, 0xa3),
            (4, 0x10, 0xa0, 0xa1),
            (8, 0x5b, 0x5b, 0x5c),
        ] {
            let pressed = down(vk) || down(lvk) || down(rvk);
            if (self.modifiers & bit != 0) != pressed {
                return false;
            }
            match self.modifiers & 0xc000 {
                0x8000 if pressed && !down(lvk) => return false,
                0x4000 if pressed && !down(rvk) => return false,
                _ => (),
            }
        }
        true
    }
}

pub(crate) unsafe fn process_hot_key(hwnd: HWND, key: u32, up: bool) -> bool {
    if !ENABLED.load(Ordering::Acquire) || legacy_paused(hwnd) {
        return false;
    }
    let mut state = [0u8; 256];
    if input::GetKeyboardState(state.as_mut_ptr()) == FALSE {
        return false;
    }
    let layout = input::GetKeyboardLayout(0);
    let selected = {
        let list = crate::thread::defer_lock(&BINDINGS);
        list.iter().copied().find(|entry| {
            let lang = language_group(entry.id);
            entry.key == key && (lang == 0 || lang == layout as u16) && entry.matches(&state, up)
        })
    };
    match selected {
        Some(Binding {
            id: 0x100..=0x11f,
            layout: target,
            ..
        }) => target != 0 && input::ActivateKeyboardLayout(target, 0) != 0,
        Some(binding) => ImmSimulateHotKey(hwnd, binding.id) != FALSE,
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_lifetime_and_unaligned_output() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut bytes = [0x5au8; 19];
            let m = bytes.as_mut_ptr().add(1).cast::<u32>();
            let k = bytes.as_mut_ptr().add(5).cast::<u32>();
            let layout = bytes.as_mut_ptr().add(9).cast::<usize>();
            assert_eq!(set_ime_hot_key(0x10b, 2, 0xe7, 1, 2), FALSE);
            assert_eq!(set_ime_hot_key(0x10b, 2, 0x44, 0x04090409, 2), TRUE);
            assert_eq!(ImmGetHotKey(0x10b, m, ptr::null_mut(), layout), FALSE);
            assert_eq!(bytes, [0x5a; 19]);
            assert_eq!(ImmGetHotKey(0x10b, m, k, layout), TRUE);
            assert_eq!(
                (
                    m.read_unaligned(),
                    k.read_unaligned(),
                    layout.read_unaligned()
                ),
                (2, 0x44, 0x04090409)
            );
            assert_eq!((bytes[0], bytes[17], bytes[18]), (0x5a, 0x5a, 0x5a));
            assert_eq!(set_ime_hot_key(0x10b, 0, 0, 0, 1), TRUE);
            let before = bytes;
            assert_eq!(ImmGetHotKey(0x10b, m, k, layout), FALSE);
            assert_eq!(bytes, before);
        }
    }
}
