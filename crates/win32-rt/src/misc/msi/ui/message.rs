// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msi/package.c and tests/{package,format}.c
// (Aric Stewart for CodeWeavers). Progress fields follow the MsiProcessMessage
// contract in MsiQuery.h. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Only the formatted text and record snapshots cross an external callback.
//! A handler is free to close the session or replace either registration.

use super::*;

const ACTION_START: u32 = 8;
const ACTION_DATA: u32 = 9;
const PROGRESS: u32 = 10;
const COMMON_DATA: u32 = 11;

#[derive(Default)]
pub(in crate::misc::msi) struct Messages {
    action: Option<(String, String)>,
    total: i64,
    ticks: i64,
    backwards: bool,
    per_record: i64,
    cancel_enabled: bool,
}

impl Messages {
    fn increment(&mut self, n: i64) {
        self.ticks = self
            .ticks
            .saturating_add(if self.backwards { -n } else { n })
            .clamp(0, self.total);
    }

    fn progress(&mut self, record: &MsiRecord) {
        let amount = i64::from(record.as_int(2).max(0));
        match record.as_int(1) {
            0 => {
                self.total = amount;
                self.backwards = record.as_int(3) == 1;
                self.ticks = if self.backwards { amount } else { 0 };
                self.per_record = 0;
            }
            1 => self.per_record = if record.as_int(3) == 1 { amount } else { 0 },
            2 => self.increment(amount),
            3 => {
                self.total = self.total.saturating_add(amount);
                if self.backwards {
                    self.ticks = self.ticks.saturating_add(amount);
                }
            }
            _ => (),
        }
    }
}

fn resource(inst: &MsiInstall, id: i32) -> Option<String> {
    lookup(inst, id).or_else(|| resources::error_message(id).map(str::to_owned))
}

struct Message {
    kind: u32,
    record: MsiRecord,
    text: String,
}

impl Message {
    fn new(inst: &MsiInstall, kind: u32, record: MsiRecord) -> Result<Self, u32> {
        let text = format_msi_record_text(Some(inst), &record)?;
        Ok(Self { kind, record, text })
    }

    fn send(self, level: u32, log: Option<&logging::Log>) -> i32 {
        let class = self.kind >> 24;
        let result = external(self.kind, &self.text, self.record);
        if result != 0 {
            return result;
        }
        let mut result = 0;
        if level & 7 != INSTALLUILEVEL_NONE {
            match class {
                ACTION_START | ACTION_DATA | PROGRESS | COMMON_DATA => result = 1, // IDOK
                0..=3 | 7 if level & 0x40 == 0 => {
                    let owner = msi_state()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .ui_owner as HWND;
                    let mut style = self.kind & 0x00ff_ffff;
                    if style & 0xf0 == 0 {
                        style |= match class {
                            2 => 0x40, // MB_ICONASTERISK
                            3 => 0x80, // MB_USERICON
                            _ => 0x30, // MB_ICONEXCLAMATION
                        };
                    }
                    result = unsafe {
                        MsiMessageBoxW(
                            owner,
                            to_wide_z(&self.text).as_ptr(),
                            to_wide_z("Windows Installer").as_ptr(),
                            style,
                            0,
                            0,
                        ) as i32
                    };
                }
                _ => (),
            }
        }
        if result == 0 {
            if let Some(log) = log {
                log.message(self.kind);
            }
        }
        result
    }
}

struct Delivery {
    level: u32,
    log: Option<Arc<logging::Log>>,
    debug: Option<Message>,
    message: Message,
    ignore_result: bool,
}

fn prepare(h: MSIHANDLE, kind: u32, rec: MSIHANDLE) -> Result<Delivery, i32> {
    let class = kind >> 24;
    if matches!(class, 12 | 13) {
        return Err(-1); // INITIALIZE and TERMINATE are reserved to MSI.
    }
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut record = match state.handles.get(&rec) {
        Some(MsiObject::Record(record)) => record.clone(),
        _ if class == COMMON_DATA => return Err(-1),
        _ => return Err(ERROR_INVALID_HANDLE as i32),
    };
    let code = record.as_int(1);
    if class == COMMON_DATA && code != 2 {
        return Err(-1);
    }
    let Some(MsiObject::Install(inst)) = state.handles.get_mut(&h) else {
        return Err(ERROR_INVALID_HANDLE as i32);
    };
    let mut ignore_result = false;
    let mut debug = None;
    let template = match class {
        0..=4 | 7 if code != MSI_NULL_INTEGER => {
            let explicit = !matches!(record.get(0), None | Some(FieldVal::Null));
            let text = if explicit {
                Some(record.as_string(0))
            } else if code >= 32 {
                resource(inst, code)
            } else {
                None
            };
            if text.is_none() && code >= 2000 {
                if code == 2726 {
                    let mut diagnostic = record.clone();
                    diagnostic.fields[0] =
                        FieldVal::Str("DEBUG: Error [1]:  Action not found: [2]".into());
                    debug =
                        Some(Message::new(inst, 0x0400_0000, diagnostic).map_err(|e| e as i32)?);
                }
                ignore_result = true;
                resource(inst, 5)
            } else {
                ignore_result = text.is_none();
                let mut prefix = resource(inst, class as i32).unwrap_or_default();
                if let Some(value) = text {
                    prefix.push_str(&value);
                }
                Some(prefix)
            }
        }
        ACTION_START => {
            inst.messages.action = match record.get(3) {
                Some(FieldVal::Str(template)) => Some((record.as_string(1), template.clone())),
                _ => None,
            };
            inst.messages.per_record = 0;
            resource(inst, 8)
        }
        ACTION_DATA => {
            inst.messages.increment(inst.messages.per_record);
            inst.messages
                .action
                .as_ref()
                .map(|(name, template)| format!("{{{{{name}: }}}}{template}"))
        }
        PROGRESS => {
            inst.messages.progress(&record);
            None
        }
        COMMON_DATA => {
            inst.messages.cancel_enabled = record.as_int(2) == 1;
            resource(inst, 11)
        }
        _ => None,
    };
    if let Some(template) = template {
        record.fields[0] = if template.is_empty() {
            FieldVal::Null
        } else {
            FieldVal::Str(template)
        };
    }
    let delivery = Delivery {
        level: inst.ui_level,
        log: inst.log.clone(),
        debug,
        message: Message::new(inst, kind, record).map_err(|e| e as i32)?,
        ignore_result,
    };
    // MSI writes generated action/error format fields back to the input
    // record. A temporary UI handle must not own the input handle itself.
    if let Some(MsiObject::Record(original)) = state.handles.get_mut(&rec) {
        original.fields[0] = delivery.message.record.fields[0].clone();
    }
    Ok(delivery)
}

pub unsafe extern "win64" fn MsiProcessMessage(h: MSIHANDLE, kind: u32, rec: MSIHANDLE) -> i32 {
    let delivery = match prepare(h, kind, rec) {
        Ok(value) => value,
        Err(error) => return error,
    };
    if let Some(debug) = delivery.debug {
        debug.send(delivery.level, delivery.log.as_deref());
    }
    let result = delivery
        .message
        .send(delivery.level, delivery.log.as_deref());
    if delivery.ignore_result {
        0
    } else {
        result
    }
}

#[cfg(test)]
mod tests;
