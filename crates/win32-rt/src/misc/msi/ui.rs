// SPDX-License-Identifier: LGPL-2.1-or-later
// Windows Installer UI state and dispatch adapted from Wine 12.0-rc2
// dlls/msi/{msi,package,custom}.c, copyright Mike McCormack, Aric Stewart,
// and CodeWeavers. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! UI registration and immediate installer error actions. Release all
//! installer locks before entering USER32 or invoking a guest callback.

use super::*;

const INSTALLMESSAGE_ERROR: u32 = 0x0100_0000;
mod message;
pub(super) use message::Messages;
pub use message::MsiProcessMessage;

#[derive(Clone, Copy, Default)]
pub(super) struct Handler {
    address: usize,
    context: usize,
    filter: u32,
    wide: bool,
}

impl Handler {
    pub(super) fn register(
        address: usize,
        filter: u32,
        context: LPVOID,
        wide: bool,
        record: bool,
    ) -> usize {
        let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        let slot = if record {
            &mut state.ui_record
        } else {
            &mut state.ui_text
        };
        let previous = std::mem::replace(
            slot,
            Self {
                address,
                context: context as usize,
                filter,
                wide,
            },
        );
        // A and W share one active text handler. A pointer of the other
        // encoding cannot be returned as a callable replacement.
        if record || previous.wide == wide {
            previous.address
        } else {
            0
        }
    }

    fn wants(&self, kind: u32) -> bool {
        self.address != 0 && self.filter & 1u32.checked_shl(kind >> 24).unwrap_or(0) != 0
    }

    unsafe fn call(self, kind: u32, value: u64) -> i32 {
        crate::call_guest8(
            self.address,
            self.context as u64,
            kind as u64,
            value,
            0,
            0,
            0,
            0,
            0,
        ) as i32
    }
}

/// Resolve a numeric type 19 Target against the Error table. A nonnumeric
/// target, or an absent table entry, uses the original formatted text.
pub(super) fn error_text(inst: &MsiInstall, text: String) -> (Option<i32>, String) {
    let Some(id) = decimal_integer(&text) else {
        return (None, text);
    };
    (Some(id), lookup(inst, id).unwrap_or(text))
}

fn lookup(inst: &MsiInstall, id: i32) -> Option<String> {
    let db = inst.db.lock().unwrap_or_else(|e| e.into_inner());
    db.tables.get("Error").and_then(|table| {
        let key = table.col_index("Error")?;
        let msg = table.col_index("Message")?;
        table.rows.iter().find_map(|row| {
            if row.get(key) != Some(&FieldVal::Int(id)) {
                return None;
            }
            match row.get(msg)? {
                FieldVal::Str(s) => Some(s.clone()),
                _ => None,
            }
        })
    })
}

fn external(kind: u32, message: &str, record: MsiRecord) -> i32 {
    let record_call = {
        let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        let handler = state.ui_record;
        handler
            .wants(kind)
            .then(|| (handler, state.alloc(MsiObject::Record(record))))
    };
    if let Some((handler, handle)) = record_call {
        let result = unsafe { handler.call(kind, u64::from(handle)) };
        // The borrowed record expires immediately after the callback.
        unsafe { MsiCloseHandle(handle) };
        if result != 0 {
            return result;
        }
    }
    // A record handler can replace or clear a text handler reentrantly.
    let handler = msi_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ui_text;
    if !handler.wants(kind) {
        return 0;
    }
    if handler.wide {
        let text = to_wide_z(message);
        unsafe { handler.call(kind, text.as_ptr() as u64) }
    } else {
        let mut text = message.as_bytes().to_vec();
        text.push(0);
        unsafe { handler.call(kind, text.as_ptr() as u64) }
    }
}

pub(super) fn show_error(level: u32, code: Option<i32>, message: &str) {
    let record = MsiRecord {
        fields: vec![
            FieldVal::Str(message.into()),
            code.map_or(FieldVal::Null, FieldVal::Int),
        ],
    };
    if external(INSTALLMESSAGE_ERROR, message, record) != 0 {
        return;
    }
    if level & 7 == INSTALLUILEVEL_NONE {
        return;
    }
    let owner = msi_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ui_owner as HWND;
    // Presentation is delegated to the same USER32 backend as the exported
    // installer message box. The action fails even if no UI is available.
    unsafe {
        MsiMessageBoxW(
            owner,
            to_wide_z(message).as_ptr(),
            std::ptr::null(),
            0,
            0,
            0,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn ui_state_exchanges_owner_and_handler_pointers_without_invoking_them() {
        unsafe {
            let mut data = [0xcdu8; 10];
            let owner = data.as_mut_ptr().add(1).cast::<HWND>();
            owner.write_unaligned(0x1234usize as HWND);
            let saved = MsiSetInternalUI(INSTALLUILEVEL_NONE, owner);
            let saved_owner = owner.read_unaligned();
            assert_eq!(MsiSetInternalUI(0x4000, owner), INSTALLUILEVEL_NOCHANGE);
            assert_eq!(owner.read_unaligned(), saved_owner);
            assert_eq!(MsiSetInternalUI(6, owner), INSTALLUILEVEL_NOCHANGE);
            assert_eq!(
                MsiSetInternalUI(INSTALLUILEVEL_NOCHANGE, owner),
                INSTALLUILEVEL_NONE
            );
            assert_eq!(owner.read_unaligned() as usize, 0x1234);
            assert_eq!(MsiSetInternalUI(saved, null_mut()), INSTALLUILEVEL_NONE);
            assert_eq!((data[0], data[9]), (0xcd, 0xcd));

            assert_eq!(MsiSetExternalUIA(0x21, 0, null_mut()), 0);
            assert_eq!(MsiSetExternalUIA(0x22, 0, null_mut()), 0x21);
            assert_eq!(MsiSetExternalUIW(0x23, 0, null_mut()), 0);
            assert_eq!(MsiSetExternalUIW(0, 0, null_mut()), 0x23);

            let previous = owner.cast::<usize>();
            assert_eq!(MsiSetExternalUIRecord(0x31, 0, null_mut(), previous), 0);
            assert_eq!(previous.read_unaligned(), 0);
            assert_eq!(MsiSetExternalUIRecord(0, 0, null_mut(), previous), 0);
            assert_eq!(previous.read_unaligned(), 0x31);
            assert_eq!((data[0], data[9]), (0xcd, 0xcd));
        }
    }
}
