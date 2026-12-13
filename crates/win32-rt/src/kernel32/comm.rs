//! Serial configuration string parsing. This does not open a serial port.

use crate::strings::{from_ansi, from_wide, to_wide_z};
use crate::teb::set_last_error;
use crate::types::{err::ERROR_INVALID_PARAMETER, BOOL, FALSE, LPCSTR, LPCWSTR, LPVOID, TRUE};

mod serial;
// @exports ClearCommBreak ClearCommError EscapeCommFunction GetCommConfig GetCommMask
// @exports GetCommModemStatus GetCommProperties GetCommState GetCommTimeouts PurgeComm
// @exports SetCommBreak SetCommConfig SetCommMask SetCommState SetCommTimeouts SetupComm
// @exports TransmitCommChar WaitCommEvent
pub use serial::{
    ClearCommBreak, ClearCommError, EscapeCommFunction, GetCommConfig, GetCommMask,
    GetCommModemStatus, GetCommProperties, GetCommState, GetCommTimeouts, PurgeComm, SetCommBreak,
    SetCommConfig, SetCommMask, SetCommState, SetCommTimeouts, SetupComm, TransmitCommChar,
    WaitCommEvent,
};

mod defaults;
// @exports CommConfigDialogA CommConfigDialogW GetDefaultCommConfigA GetDefaultCommConfigW
// @exports SetDefaultCommConfigA SetDefaultCommConfigW
pub use defaults::{
    CommConfigDialogA, CommConfigDialogW, GetDefaultCommConfigA, GetDefaultCommConfigW,
    SetDefaultCommConfigA, SetDefaultCommConfigW,
};

// Serial control strings. Adapted from Wine 12.0-rc2 dlls/kernel32/comm.c
// (Erik Bos, Copyright 1996 Marcus Meissner), LGPL-2.1-or-later.
// A command updates only the fields named by the caller. Collect those changes
// before touching either guest structure so that a later bad token cannot leave
// a half-applied DCB or timeout.
#[derive(Default)]
struct CommSettings {
    baud: Option<u32>,
    data: Option<u8>,
    parity: Option<u8>,
    stop: u8,
    flags_mask: u32,
    flags_value: u32,
    timeout: Option<bool>,
}

impl CommSettings {
    // Bit positions in the DWORD at offset 8 of the Win32 DCB (winbase.h).
    const CTS: u32 = 1 << 2;
    const DSR: u32 = 1 << 3;
    const DTR: u32 = 3 << 4;
    const DSR_SENSITIVITY: u32 = 1 << 6;
    const XON: u32 = (1 << 8) | (1 << 9);
    const RTS: u32 = 3 << 12;

    fn set_flags(&mut self, mask: u32, value: u32) {
        self.flags_mask |= mask;
        self.flags_value = (self.flags_value & !mask) | value;
    }

    fn parse(definition: &str) -> Option<Self> {
        fn number(s: &str) -> Option<u32> {
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            // Wine uses the unsigned 32-bit wcstoul result.
            Some(s.parse().unwrap_or(u32::MAX))
        }

        fn data_bits(s: &str) -> Option<u8> {
            let bits = number(s)?;
            (5..=8).contains(&bits).then_some(bits as u8)
        }

        fn parity(s: &str) -> Option<u8> {
            match s {
                "n" => Some(0),
                "o" => Some(1),
                "e" => Some(2),
                "m" => Some(3),
                "s" => Some(4),
                _ => None,
            }
        }

        fn stop_bits(s: &str) -> Option<u8> {
            if s == "1.5" {
                return Some(1);
            }
            match number(s)? {
                1 => Some(0),
                2 => Some(2),
                _ => None,
            }
        }

        let lower = definition.to_ascii_lowercase();
        let mut body = lower.as_str();
        if let Some(port) = body.strip_prefix("com") {
            if !matches!(port.as_bytes().first(), Some(b'1'..=b'9')) {
                return None;
            }
            body = port.trim_start_matches(|ch: char| ch.is_ascii_digit());
            if !body.starts_with([' ', ':']) {
                return None;
            }
            body = body.trim_start_matches(' ');
            if let Some(rest) = body.strip_prefix(':') {
                body = rest.trim_start_matches(' ');
            }
        } else if body.starts_with(' ') {
            return None;
        }

        let mut out = Self::default();
        if body.contains(',') {
            let mut fields = body.split(',').map(|s| s.trim_matches(' '));
            out.baud = Some(match number(fields.next()?)? {
                rate @ (11 | 30 | 60) => rate * 10,
                rate @ (12 | 24 | 48 | 96) => rate * 100,
                19 => 19200,
                rate => rate,
            });
            out.parity = Some(parity(fields.next()?)?);
            out.data = Some(data_bits(fields.next()?)?);
            out.stop = stop_bits(fields.next()?)?;
            let enabled = (1 << 4) | (1 << 12);
            let flow = match fields.next().unwrap_or("") {
                "" => enabled,
                "x" => enabled | Self::XON,
                "p" => (2 << 4) | (2 << 12) | Self::CTS | Self::DSR,
                _ => return None,
            };
            if fields.next().is_some() {
                return None;
            }
            out.set_flags(
                Self::XON | Self::CTS | Self::DSR | Self::DTR | Self::RTS,
                flow,
            );
        } else {
            if body.ends_with(' ') {
                return None;
            }
            let mut stop = None;
            for token in body.split(' ').filter(|s| !s.is_empty()) {
                let (name, value) = token.split_once('=')?;
                match name {
                    "baud" => out.baud = Some(number(value)?),
                    "parity" => out.parity = Some(parity(value)?),
                    "data" => out.data = Some(data_bits(value)?),
                    "stop" => stop = Some(stop_bits(value)?),
                    _ => {
                        let on = match value {
                            "on" => true,
                            "off" => false,
                            _ => return None,
                        };
                        let (mask, enabled) = match name {
                            "to" => {
                                out.timeout = Some(on);
                                continue;
                            }
                            "xon" => (Self::XON, Self::XON),
                            "octs" => (Self::CTS, Self::CTS),
                            "odsr" => (Self::DSR, Self::DSR),
                            "dtr" => (Self::DTR, 1 << 4),
                            "rts" => (Self::RTS, 1 << 12),
                            "idsr" => (Self::DSR_SENSITIVITY, Self::DSR_SENSITIVITY),
                            _ => return None,
                        };
                        out.set_flags(mask, if on { enabled } else { 0 });
                    }
                }
            }
            out.stop = stop.unwrap_or(if out.baud == Some(110) { 2 } else { 0 });
        }
        Some(out)
    }
}

pub unsafe extern "win64" fn BuildCommDCBW(lp_def: LPCWSTR, lp_dcb: LPVOID) -> BOOL {
    BuildCommDCBAndTimeoutsW(lp_def, lp_dcb, std::ptr::null_mut())
}

pub unsafe extern "win64" fn BuildCommDCBAndTimeoutsW(
    lp_def: LPCWSTR,
    lp_dcb: LPVOID,
    lp_comm_timeouts: LPVOID,
) -> BOOL {
    if lp_def.is_null() || lp_dcb.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let settings = CommSettings::parse(&from_wide(lp_def));
    let dcb = lp_dcb.cast::<u8>();
    // Wine sets DCBlength even on syntax errors, consistent with Win9x MSLU.
    dcb.cast::<u32>().write_unaligned(28);
    let Some(settings) = settings else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if let Some(rate) = settings.baud {
        dcb.add(4).cast::<u32>().write_unaligned(rate);
    }
    if settings.flags_mask != 0 {
        let flags = dcb.add(8).cast::<u32>();
        flags.write_unaligned(
            (flags.read_unaligned() & !settings.flags_mask) | settings.flags_value,
        );
    }
    if let Some(bits) = settings.data {
        dcb.add(18).write_unaligned(bits);
    }
    if let Some(parity) = settings.parity {
        // The parity byte is independent of the fParity enable bit.
        dcb.add(19).write_unaligned(parity);
    }
    dcb.add(20).write_unaligned(settings.stop);
    if let (Some(enabled), false) = (settings.timeout, lp_comm_timeouts.is_null()) {
        let timeout = if enabled { 60_000 } else { 0 };
        lp_comm_timeouts
            .cast::<[u32; 5]>()
            .write_unaligned([0, 0, 0, 0, timeout]);
    }
    TRUE
}

pub unsafe extern "win64" fn BuildCommDCBA(def: LPCSTR, dcb: LPVOID) -> BOOL {
    BuildCommDCBAndTimeoutsA(def, dcb, std::ptr::null_mut())
}

pub unsafe extern "win64" fn BuildCommDCBAndTimeoutsA(
    def: LPCSTR,
    dcb: LPVOID,
    timeouts: LPVOID,
) -> BOOL {
    if def.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    BuildCommDCBAndTimeoutsW(to_wide_z(&from_ansi(def)).as_ptr(), dcb, timeouts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_and_wide_definitions_have_identical_layouts() {
        let mut a = [0xa5u8; 28];
        let mut w = a;
        let mut timeouts = [1u32; 5];
        unsafe {
            let mut def = b"COM2:baud=9600 data=8 stop=1 to=off".to_vec();
            let wide = to_wide_z(std::str::from_utf8(&def).unwrap());
            def.push(0);
            assert_eq!(
                BuildCommDCBAndTimeoutsA(
                    def.as_ptr(),
                    a.as_mut_ptr().cast(),
                    timeouts.as_mut_ptr().cast()
                ),
                TRUE
            );
            assert_eq!(timeouts, [0; 5]);
            assert_eq!(BuildCommDCBW(wide.as_ptr(), w.as_mut_ptr().cast()), TRUE);
            assert_eq!(a, w);
            assert_eq!(
                BuildCommDCBA(std::ptr::null(), a.as_mut_ptr().cast()),
                FALSE
            );
            assert_eq!(BuildCommDCBA(def.as_ptr(), std::ptr::null_mut()), FALSE);
            assert_eq!(a, w);
        }
    }

    #[test]
    fn comm_settings_preserve_unrelated_bits_and_unaligned_storage() {
        // Examples exercising both grammars in Wine dlls/kernel32/tests/comm.c.
        unsafe {
            let mut dcb_buf = [0xffu8; 30];
            let dcb = dcb_buf.as_mut_ptr().add(1);
            let mut timeout_buf = [0xa5u8; 22];
            let timeouts = timeout_buf.as_mut_ptr().add(1);
            let def =
                to_wide_z("Com17 : baud=110 parity=E data=7 xon=off octs=on dtr=on rts=off to=on");
            let mut unaligned = vec![0u8; 1 + def.len() * 2];
            let def_ptr = unaligned.as_mut_ptr().add(1);
            std::ptr::copy_nonoverlapping(def.as_ptr().cast::<u8>(), def_ptr, def.len() * 2);
            assert_eq!(
                BuildCommDCBAndTimeoutsW(def_ptr.cast(), dcb.cast(), timeouts.cast()),
                TRUE
            );
            assert_eq!(dcb.cast::<u32>().read_unaligned(), 28);
            assert_eq!(dcb.add(4).cast::<u32>().read_unaligned(), 110);
            assert_eq!(dcb.add(8).cast::<u32>().read_unaligned(), !0x3320u32);
            assert_eq!(&dcb_buf[19..22], &[7, 2, 2]);
            assert_eq!(
                timeouts.cast::<[u32; 5]>().read_unaligned(),
                [0, 0, 0, 0, 60_000]
            );
            assert_eq!((dcb_buf[0], dcb_buf[29]), (0xff, 0xff));
            assert_eq!((timeout_buf[0], timeout_buf[21]), (0xa5, 0xa5));

            for (def, rate, flags) in [
                ("19, m, 5, 1.5, P", 19200, 0x202c),
                ("96,N,8,1 , x ", 9600, 0x1310),
                ("11,s,8,2", 110, 0x1010),
            ] {
                assert_eq!(BuildCommDCBW(to_wide_z(def).as_ptr(), dcb.cast()), TRUE);
                assert_eq!(dcb.add(4).cast::<u32>().read_unaligned(), rate);
                assert_eq!(dcb.add(8).cast::<u32>().read_unaligned() & 0x333c, flags);
            }
            let def = to_wide_z("baud=110 stop=1.5 parity=o xon=on xon=off");
            assert_eq!(
                BuildCommDCBAndTimeoutsW(def.as_ptr(), dcb.cast(), timeouts.cast()),
                TRUE
            );
            assert_eq!(&dcb_buf[19..22], &[8, 1, 1]);
            assert_eq!(
                timeouts.cast::<[u32; 5]>().read_unaligned(),
                [0, 0, 0, 0, 60_000]
            );
            assert_eq!(dcb.add(8).cast::<u32>().read_unaligned() & 0x0300, 0);
        }
    }

    #[test]
    fn comm_settings_do_not_partially_apply_invalid_definitions() {
        unsafe {
            for def in [
                "COM0:baud=9600",
                "COM3baud=100",
                " baud=300",
                "baud= 9600",
                "baud=9600,data=8",
                "baud=44 parity=no",
                "to=on data=9",
                "stop=3",
                "96,n,4,1",
                "96,n,8,1,K",
                "96,n,8,1,X,",
                "to=off mystery=on",
            ] {
                let mut dcb = [0x5au8; 28];
                let mut timeouts = [1u32; 5];
                assert_eq!(
                    BuildCommDCBAndTimeoutsW(
                        to_wide_z(def).as_ptr(),
                        dcb.as_mut_ptr().cast(),
                        timeouts.as_mut_ptr().cast()
                    ),
                    FALSE,
                    "{def}"
                );
                assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
                assert_eq!(&dcb[..4], &28u32.to_le_bytes());
                assert_eq!(&dcb[4..], &[0x5a; 24]);
                assert_eq!(timeouts, [1; 5]);
            }
            assert_eq!(BuildCommDCBW(std::ptr::null(), std::ptr::null_mut()), FALSE);
        }
    }
}
