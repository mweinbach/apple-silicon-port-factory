//! Translation of HID keyboard-page usages to PS/2 Scan Code Set 1.
//!
//! References: WDK HidP_TranslateUsagesToI8042ScanCodes and Microsoft's
//! "Keyboard Input Overview" scan-code table for usage page 0x07.
//! https://learn.microsoft.com/windows/win32/inputdev/about-keyboard-input

use super::{HIDP_STATUS_SUCCESS, NTSTATUS};
use std::ffi::c_void;

const HIDP_STATUS_I8042_TRANS_UNKNOWN: NTSTATUS = 0xC011_0009u32 as i32;
const CTRL: u32 = (1 << 0) | (1 << 4);
const ALT: u32 = (1 << 2) | (1 << 6);

// The high byte is the optional E0 prefix. Pause is handled separately
// because its E1 sequence already includes the release.
#[rustfmt::skip]
fn make_code(usage: u16, modifiers: u32) -> Option<u16> {
    const STANDARD: [u16; 0x74] = [
        // 00..0f
        0, 0xff, 0, 0, 0x1e, 0x30, 0x2e, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26,
        // 10..1f
        0x32, 0x31, 0x18, 0x19, 0x10, 0x13, 0x1f, 0x14, 0x16, 0x2f, 0x11, 0x2d, 0x15, 0x2c, 0x02, 0x03,
        // 20..2f
        0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x1c, 0x01, 0x0e, 0x0f, 0x39, 0x0c, 0x0d, 0x1a,
        // 30..3f
        0x1b, 0x2b, 0x2b, 0x27, 0x28, 0x29, 0x33, 0x34, 0x35, 0x3a, 0x3b, 0x3c, 0x3d, 0x3e, 0x3f, 0x40,
        // 40..4f
        0x41, 0x42, 0x43, 0x44, 0x57, 0x58, 0xe037, 0x46, 0, 0xe052, 0xe047, 0xe049, 0xe053, 0xe04f, 0xe051, 0xe04d,
        // 50..5f
        0xe04b, 0xe050, 0xe048, 0x45, 0xe035, 0x37, 0x4a, 0x4e, 0xe01c, 0x4f, 0x50, 0x51, 0x4b, 0x4c, 0x4d, 0x47,
        // 60..6f
        0x48, 0x49, 0x52, 0x53, 0x56, 0xe05d, 0xe05e, 0x59, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x6b,
        // 70..73
        0x6c, 0x6d, 0x6e, 0x76,
    ];
    let code = match usage {
        0x46 if modifiers & ALT != 0 => 0x54, // Alt+PrintScreen is SysRq
        0x85 => 0x7e, // keypad comma
        0x87..=0x8c => [0x73, 0x70, 0x7d, 0x79, 0x7b, 0x5c][(usage - 0x87) as usize],
        0x90..=0x94 => [0x72, 0x71, 0x78, 0x77, 0x76][(usage - 0x90) as usize],
        0xe0..=0xe7 => [0x1d, 0x2a, 0x38, 0xe05b, 0xe01d, 0x36, 0xe038, 0xe05c][(usage - 0xe0) as usize],
        _ => *STANDARD.get(usage as usize)?,
    };
    (code != 0).then_some(code)
}

pub(super) unsafe fn translate(
    changed: *const u16,
    length: u32,
    action: u32,
    modifiers: *mut u32,
    insert_codes: usize,
    context: *mut c_void,
) -> NTSTATUS {
    if length == 0 {
        return HIDP_STATUS_SUCCESS;
    }
    if action > 1 || changed.is_null() || modifiers.is_null() || insert_codes == 0 {
        return 0xC000_000Du32 as i32; // STATUS_INVALID_PARAMETER
    }
    if crate::kernel32::memory::inaccessible(modifiers as usize, 4, true).is_some() {
        return 0xC000_000Du32 as i32;
    }
    let Some(usages) = super::read_usage_list(changed, length) else {
        return 0xC000_000Du32 as i32;
    };
    let make = action == 1;
    let send = |bytes: &[u8]| {
        crate::call_guest8(
            insert_codes,
            context as u64,
            bytes.as_ptr() as u64,
            bytes.len() as u64,
            0,
            0,
            0,
            0,
            0,
        );
    };
    for usage in usages {
        let state = modifiers.read_unaligned();
        if usage == 0x48 {
            if make {
                // The callback accepts at most four bytes per scan code.
                if state & CTRL != 0 {
                    send(&[0xe0, 0x46, 0xe0, 0xc6]);
                } else {
                    send(&[0xe1, 0x1d, 0x45]);
                    send(&[0xe1, 0x9d, 0xc5]);
                }
            }
            continue;
        }
        let Some(code) = make_code(usage, state) else {
            return HIDP_STATUS_I8042_TRANS_UNKNOWN;
        };
        // LANG1/LANG2 generate a release only. ErrorRollOver has no break.
        if (make && matches!(usage, 0x90 | 0x91)) || (!make && usage == 1) {
            continue;
        }
        let mask = match usage {
            0xe0..=0xe7 => 1 << (usage - 0xe0),
            0x39 => 1 << 8,
            0x47 => 1 << 9,
            0x53 => 1 << 10,
            _ => 0,
        };
        if mask != 0 {
            modifiers.write_unaligned(if make { state | mask } else { state & !mask });
        }
        let [prefix, scan] = code.to_be_bytes();
        let bytes = [prefix, if make { scan } else { scan | 0x80 }];
        send(&bytes[usize::from(prefix == 0)..]);
    }
    HIDP_STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::hid::HidP_TranslateUsagesToI8042ScanCodes;

    unsafe extern "win64" fn collect(ctx: *mut c_void, bytes: *const u8, len: u32) -> u8 {
        let output = &mut *ctx.cast::<Vec<Vec<u8>>>();
        output.push(std::slice::from_raw_parts(bytes, len as usize).to_vec());
        1
    }

    #[test]
    fn keyboard_usages_emit_ordered_make_and_break_and_stop_on_unknown() {
        unsafe {
            let mut events: Vec<Vec<u8>> = Vec::new();
            let mut state = [0xCCu8; 6];
            let modifiers = state.as_mut_ptr().add(1).cast::<u32>();
            modifiers.write_unaligned(1 << 23);
            let callback = collect as *const () as usize;
            let ctx = (&mut events as *mut Vec<Vec<u8>>).cast::<c_void>();
            let mut input = [0u8; 13];
            let changes = input.as_mut_ptr().add(1).cast::<u16>();
            for (i, key) in [0xe4, 0x04, 0x52, 0x48, 0, 0xFFFF].into_iter().enumerate() {
                changes.add(i).write_unaligned(key);
            }
            assert_eq!(
                HidP_TranslateUsagesToI8042ScanCodes(changes, 6, 1, modifiers, callback, ctx),
                HIDP_STATUS_SUCCESS
            );
            assert_eq!(
                events,
                [
                    vec![0xe0, 0x1d],
                    vec![0x1e],
                    vec![0xe0, 0x48],
                    vec![0xe0, 0x46, 0xe0, 0xc6]
                ]
            );
            assert_eq!(modifiers.read_unaligned(), (1 << 23) | (1 << 4));
            events.clear();
            assert_eq!(
                translate(changes, 6, 0, modifiers, callback, ctx),
                HIDP_STATUS_SUCCESS
            );
            assert_eq!(events, [vec![0xe0, 0x9d], vec![0x9e], vec![0xe0, 0xc8]]);
            assert_eq!(modifiers.read_unaligned(), 1 << 23);
            assert_eq!((state[0], state[5]), (0xCC, 0xCC));

            events.clear();
            let keys = [0xe2, 0x46, 0xffff, 0x04];
            assert_eq!(
                translate(keys.as_ptr(), 4, 1, modifiers, callback, ctx),
                HIDP_STATUS_I8042_TRANS_UNKNOWN
            );
            assert_eq!(events, [vec![0x38], vec![0x54]]);
            assert_eq!(modifiers.read_unaligned(), (1 << 23) | 4);
            assert!(translate(keys.as_ptr(), 4, 2, modifiers, callback, ctx) < 0);
            assert!(translate(keys.as_ptr(), 4, 0, modifiers, 0, ctx) < 0);
            assert_eq!(events.len(), 2);
        }
    }
}
