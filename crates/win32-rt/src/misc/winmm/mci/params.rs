// Parameter layouts from Wine 12.0-rc2 include/mmsystem.h, dlls/winmm/mci.c
// and dlls/mciwave/mciwave.c. Copyright 1994 Martin Ayotte, 1998-2000,
// 2005 Eric Pouech and the Wine project. SPDX-License-Identifier: LGPL-2.1-or-later
//! Snapshot packed Win64 inputs before dispatch. Only the selected return
//! field is copied back. A device driver may reenter or release guest memory
//! while handling a command.

use super::*;
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, read_terminated_text, write_guest_io_bytes};
use crate::types::err;

#[derive(Clone, Copy)]
pub(super) enum Encoding {
    Ansi,
    Wide,
}

impl Encoding {
    pub(super) fn read(self, p: usize) -> MciResult<String> {
        if p <= u16::MAX as usize {
            return Err(NULL_BLOCK);
        }
        // Bound the parser and require the terminator, including across pages.
        read_terminated_text(p, matches!(self, Self::Wide), 32768).map_err(|code| match code {
            err::ERROR_NOT_ENOUGH_MEMORY => OUT_OF_MEMORY,
            err::ERROR_INSUFFICIENT_BUFFER => OVERFLOW,
            _ => NULL_BLOCK,
        })
    }

    pub(super) unsafe fn output(self, dst: *mut u8, cap: u32, value: &str, exact: bool) -> MciResult<()> {
        let cap = cap as usize;
        if cap == 0 {
            return Err(OVERFLOW);
        }
        // Allocate for the reply, never for the caller's DWORD capacity.
        let bytes = match self {
            Self::Ansi => {
                if exact && value.len() >= cap {
                    return Err(OVERFLOW);
                }
                // The runtime's ANSI code page is UTF-8.
                let end = value.floor_char_boundary(cap - 1);
                let mut bytes = value.as_bytes()[..end].to_vec();
                bytes.push(0);
                bytes
            }
            Self::Wide => {
                let mut units = to_wide_z(value);
                if units.len() > cap {
                    if exact {
                        return Err(OVERFLOW);
                    }
                    units.truncate(cap - 1);
                    if units.last().is_some_and(|u| (0xd800..=0xdbff).contains(u)) {
                        units.pop();
                    }
                    units.push(0);
                }
                units.into_iter().flat_map(u16::to_le_bytes).collect()
            }
        };
        write_guest(dst as usize, &bytes)
    }
}

unsafe fn read_guest(addr: usize, bytes: &mut [u8]) -> MciResult<()> {
    if addr <= u16::MAX as usize || !guest_io_accessible(addr, bytes.len(), false) {
        return Err(NULL_BLOCK);
    }
    read_guest_io_bytes(addr as *const u8, bytes).map_err(|_| NULL_BLOCK)
}

pub(super) unsafe fn write_guest(addr: usize, bytes: &[u8]) -> MciResult<()> {
    if addr <= u16::MAX as usize || !guest_io_accessible(addr, bytes.len(), true) {
        return Err(NULL_BLOCK);
    }
    write_guest_io_bytes(addr as *mut u8, bytes).map_err(|_| NULL_BLOCK)
}

fn result_bytes(msg: u32) -> usize {
    match msg {
        STATUS => 8, // DWORD_PTR
        OPEN | CAPS => 4,
        _ => 0,
    }
}

pub(super) unsafe fn write_result(param: usize, msg: u32, value: usize) -> MciResult<()> {
    write_guest(param.checked_add(8).ok_or(NULL_BLOCK)?, &value.to_le_bytes()[..result_bytes(msg)])
}

pub(super) unsafe fn clean_driver_result(param: usize, msg: u32) -> MciResult<()> {
    let mut value = [0u8; 2];
    read_guest(param.checked_add(8).ok_or(NULL_BLOCK)?, &mut value)?;
    write_result(param, msg, u16::from_le_bytes(value) as usize)
}

pub(super) unsafe fn snapshot(id: u32, msg: u32, flags: u32, param: usize) -> MciResult<[u8; 48]> {
    // Snapshot only through the last selected field, including when a
    // caller supplies the short generic SET structure.
    let mut bytes = [0u8; 48];
    let read = match msg {
        OPEN if flags & ALIAS != 0 => 36,
        OPEN if flags & ELEMENT != 0 => 28,
        OPEN if flags & TYPE != 0 => 20,
        STATUS if flags & TRACK != 0 => 24,
        STATUS | INFO => 20,
        CAPS => 16,
        BREAK if flags & system::BREAK_HWND != 0 => 20,
        BREAK if flags & system::BREAK_KEY != 0 => 12,
        BREAK => 8,
        SOUND if flags & system::SOUND_NAME != 0 => 16,
        SYSINFO if id != ALL && flags & INSTALLNAME == 0 => 28,
        SYSINFO if flags & NAME != 0 => 24,
        SYSINFO => 20,
        SET if flags & FORMAT_MASK != 0 => FORMAT_FIELDS
            .iter()
            .rev()
            .find_map(|&(_, bit, offset, width)| (flags & bit != 0).then_some(offset + width))
            .ok_or(BAD_KEYWORD)?,
        SET if flags & WAVE_OUTPUT != 0 => 24,
        SET if flags & AUDIO != 0 => 16,
        SET if flags & TIME_FORMAT != 0 => 12,
        PLAY if flags & TO != 0 => 16,
        PLAY if flags & FROM != 0 => 12,
        SEEK if flags & TO != 0 => 12,
        PLAY | SEEK | OPEN | SET => 8,
        _ if flags & NOTIFY != 0 && (msg != CLOSE || param != 0) => 8,
        _ => 0,
    };
    if read > 0 {
        read_guest(param, &mut bytes[..read])?;
    }
    let write = result_bytes(msg);
    if write > 0 && !guest_io_accessible(param.checked_add(8).ok_or(NULL_BLOCK)?, write, true) {
        return Err(NULL_BLOCK);
    }
    Ok(bytes)
}

// MCI_*_PARMS have pack(1) on Win64. Only read inputs selected by flags.
// In particular, MCI_OPEN_PARMS starts its three pointers at 12, 20, 28.
// MCI_STATUS_PARMS.dwReturn is DWORD_PTR, GETDEVCAPS.dwReturn is DWORD.
pub(super) struct Params(pub(super) *mut u8);

impl Params {
    pub(super) unsafe fn read<T: Copy>(&self, offset: usize) -> T {
        self.0.add(offset).cast::<T>().read_unaligned()
    }

    pub(super) unsafe fn write<T>(&self, offset: usize, value: T) {
        self.0.add(offset).cast::<T>().write_unaligned(value);
    }

    pub(super) unsafe fn open(&self, flags: u32, enc: Encoding) -> MciResult<Open> {
        if flags & !(SHAREABLE | ELEMENT | ELEMENT_ID | ALIAS | TYPE_ID | TYPE) != 0 {
            return Err(UNSUPPORTED);
        }
        if flags & ELEMENT_ID != 0 && flags & ELEMENT == 0 {
            return Err(INCOMPATIBLE);
        }
        if flags & ELEMENT_ID != 0 && flags & TYPE == 0 {
            return Err(TYPE_REQUIRED);
        }
        if flags & TYPE_ID != 0 && flags & TYPE == 0 {
            return Err(INCOMPATIBLE);
        }
        let mut open = Open { shareable: flags & SHAREABLE != 0, ..Default::default() };
        if flags & TYPE != 0 {
            let p: usize = self.read(12);
            if flags & TYPE_ID != 0 {
                let kind = (p & 0xffff).checked_sub(513).ok_or(BAD_INTEGER)?;
                open.kind = Some((*DEVICE_TYPES.get(kind).ok_or(BAD_INTEGER)?).into());
                open.type_id = Some(p);
            } else {
                let kind = enc.read(p)?;
                if let Some((kind, file)) = kind.split_once('!') {
                    if flags & ELEMENT != 0 {
                        return Err(BAD_KEYWORD);
                    }
                    open.kind = Some(kind.into());
                    open.file = Some(file.into());
                } else {
                    open.kind = Some(kind);
                }
            }
        }
        if flags & ELEMENT_ID != 0 {
            // MCI_OPEN_ELEMENT_ID makes this an opaque DWORD, not a pointer.
            open.element_id = Some(self.read(20));
        } else if flags & ELEMENT != 0 {
            open.file = Some(enc.read(self.read(20))?);
        }
        if flags & ALIAS != 0 {
            open.alias = Some(enc.read(self.read(28))?);
        }
        Ok(open)
    }

    pub(super) unsafe fn operation(&self, msg: u32, flags: u32) -> MciResult<Operation> {
        Ok(match msg {
            STATUS if flags & ITEM == 0 => return Err(MISSING_PARAMETER),
            STATUS if flags & !(ITEM | START | TRACK) == 0 => Operation::Status {
                item: self.read(16),
                start: flags & START != 0,
                track: (flags & TRACK != 0).then(|| self.read(20)),
            },
            CAPS if flags == ITEM => Operation::Capability(self.read(12)),
            CAPS => return Err(BAD_COMMAND),
            SET if flags != 0
                && flags & !(TIME_FORMAT | WAVE_OUTPUT | ANY_OUTPUT | AUDIO | AUDIO_ON | AUDIO_OFF | FORMAT_MASK)
                    == 0 =>
            {
                Operation::Set(Settings {
                    audio: match flags & (AUDIO | AUDIO_ON | AUDIO_OFF) {
                        0 => None,
                        flags if flags == AUDIO | AUDIO_ON => Some((self.read(12), true)),
                        flags if flags == AUDIO | AUDIO_OFF => Some((self.read(12), false)),
                        AUDIO => return Err(BAD_INTEGER),
                        _ => return Err(INCOMPATIBLE),
                    },
                    time_format: (flags & TIME_FORMAT != 0).then(|| self.read(8)),
                    output: (flags & WAVE_OUTPUT != 0).then(|| self.read(20)),
                    any_output: flags & ANY_OUTPUT != 0,
                    format: FORMAT_FIELDS.map(|(_, bit, offset, width)| {
                        (flags & bit != 0).then(|| {
                            if width == 2 {
                                self.read::<u16>(offset) as u32
                            } else {
                                self.read(offset)
                            }
                        })
                    }),
                })
            }
            CUE if matches!(flags, 0 | WAVE_OUTPUT | WAVE_INPUT) => Operation::Cue(flags),
            CUE => return Err(INCOMPATIBLE),
            PLAY if flags & !(FROM | TO) == 0 => Operation::Play {
                from: (flags & FROM != 0).then(|| self.read(8)),
                to: (flags & TO != 0).then(|| self.read(12)),
            },
            STOP if flags == 0 => Operation::Stop,
            PAUSE | RESUME if flags == 0 => Operation::Pause(msg == PAUSE),
            PLAY | STOP | PAUSE | RESUME => return Err(BAD_KEYWORD),
            SEEK => Operation::Seek(match flags {
                0 => return Err(MISSING_PARAMETER),
                SEEK_START => SeekTo::Start,
                SEEK_END => SeekTo::End,
                TO => SeekTo::Time(self.read(8)),
                _ => return Err(INCOMPATIBLE),
            }),
            INFO => Operation::Info(flags),
            _ => Operation::Unsupported,
        })
    }
}
