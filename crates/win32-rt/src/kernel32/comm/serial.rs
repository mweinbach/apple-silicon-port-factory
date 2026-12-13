//! Serial control requests. Adapted from Wine 12.0-rc2 dlls/kernelbase/file.c,
//! John Burton 1993, Alexandre Julliard 1996, 2004, Jeff Zaroyko 2008.
//! IOCTLs follow include/ddk/ntddser.h. LGPL-2.1-or-later.
//! The guest device manager owns every request. Ordinary files and events
//! must never masquerade as COM ports, even after setting a default DCB.

use crate::kernel32::{
    file::{DeviceIoControl, OVERLAPPED},
    guest,
};
use crate::types::{err, BOOL, HANDLE, TRUE};
use std::ptr::{null, null_mut};

const fn serial(function: u32) -> u32 {
    (0x1b << 16) | (function << 2)
}

unsafe fn issue(h: HANDLE, function: u32, input: &[u8], output: &mut [u8]) -> Result<(), u32> {
    let mut returned = 0;
    let ok = DeviceIoControl(
        h,
        serial(function),
        if input.is_empty() {
            null()
        } else {
            input.as_ptr().cast()
        },
        input.len() as u32,
        if output.is_empty() {
            null_mut()
        } else {
            output.as_mut_ptr().cast()
        },
        output.len() as u32,
        &mut returned,
        null_mut(),
    );
    if ok == 0 {
        Err(crate::teb::last_error())
    } else if returned as usize != output.len() {
        Err(err::ERROR_BAD_LENGTH)
    } else {
        Ok(())
    }
}

fn finish(result: Result<(), u32>) -> BOOL {
    match result {
        Ok(()) => TRUE,
        Err(e) => guest::fail(e),
    }
}

unsafe fn output<const N: usize>(h: HANDLE, function: u32, out: *mut u8) -> BOOL {
    if out.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::writable(out, N) {
        return guest::fail(err::ERROR_NOACCESS);
    }
    let mut buf = [0; N];
    finish(issue(h, function, &[], &mut buf).and_then(|_| guest::write(out, &buf)))
}

pub unsafe extern "win64" fn GetCommMask(h: HANDLE, mask: *mut u32) -> BOOL {
    output::<4>(h, 16, mask.cast())
}

pub unsafe extern "win64" fn SetCommMask(h: HANDLE, mask: u32) -> BOOL {
    finish(issue(h, 17, &mask.to_le_bytes(), &mut []))
}

pub unsafe extern "win64" fn GetCommModemStatus(h: HANDLE, status: *mut u32) -> BOOL {
    output::<4>(h, 26, status.cast())
}

pub unsafe extern "win64" fn GetCommProperties(h: HANDLE, prop: *mut u8) -> BOOL {
    output::<64>(h, 29, prop)
}

pub unsafe extern "win64" fn GetCommTimeouts(h: HANDLE, timeouts: *mut u8) -> BOOL {
    output::<20>(h, 8, timeouts)
}

pub unsafe extern "win64" fn SetCommTimeouts(h: HANDLE, timeouts: *const u8) -> BOOL {
    if timeouts.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    finish(guest::read::<20>(timeouts).and_then(|buf| issue(h, 7, &buf, &mut [])))
}

pub unsafe extern "win64" fn SetupComm(h: HANDLE, input: u32, output: u32) -> BOOL {
    let mut sizes = [0; 8];
    sizes[..4].copy_from_slice(&input.to_le_bytes());
    sizes[4..].copy_from_slice(&output.to_le_bytes());
    finish(issue(h, 2, &sizes, &mut []))
}

pub unsafe extern "win64" fn TransmitCommChar(h: HANDLE, ch: i8) -> BOOL {
    finish(issue(h, 6, &[ch as u8], &mut []))
}

pub unsafe extern "win64" fn PurgeComm(h: HANDLE, flags: u32) -> BOOL {
    if flags & !0xf != 0 || flags == 0 {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    finish(issue(h, 19, &flags.to_le_bytes(), &mut []))
}

pub unsafe extern "win64" fn WaitCommEvent(
    h: HANDLE,
    events: *mut u32,
    ov: *mut OVERLAPPED,
) -> BOOL {
    if ov.is_null() {
        return output::<4>(h, 18, events.cast());
    }
    // Pending I/O retains both pointers. A temporary copy on this stack
    // would be invalid as soon as the driver reports ERROR_IO_PENDING.
    use crate::kernel32::memory::inaccessible;
    if inaccessible(events as usize, 4, true).is_some()
        || inaccessible(ov as usize, std::mem::size_of::<OVERLAPPED>(), true).is_some()
    {
        return guest::fail(err::ERROR_NOACCESS);
    }
    DeviceIoControl(h, serial(18), null(), 0, events.cast(), 4, null_mut(), ov)
}

pub unsafe extern "win64" fn EscapeCommFunction(h: HANDLE, op: u32) -> BOOL {
    // SETXOFF, SETXON, SETRTS, CLRRTS, SETDTR, CLRDTR, RESETDEV,
    // SETBREAK and CLRBREAK map to separate serial driver operations.
    let Some(&function) = [0, 14, 15, 12, 13, 9, 10, 11, 4, 5]
        .get(op as usize)
        .filter(|&&f| f != 0)
    else {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    };
    finish(issue(h, function, &[], &mut []))
}

pub unsafe extern "win64" fn ClearCommBreak(h: HANDLE) -> BOOL {
    EscapeCommFunction(h, 9)
}

pub unsafe extern "win64" fn SetCommBreak(h: HANDLE) -> BOOL {
    EscapeCommFunction(h, 8)
}

fn dword(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}

fn status_fields(s: &[u8; 20]) -> (u32, [u8; 12]) {
    let raw = dword(s);
    // SERIAL_ERROR_BREAK, FRAMING, OVERRUN, QUEUEOVERRUN, PARITY.
    let errors = ((raw & 1) << 4)
        | ((raw & 2) << 2)
        | ((raw & 4) >> 1)
        | ((raw & 8) >> 3)
        | ((raw & 0x10) >> 2);
    let flags = (dword(&s[4..]) & 31) | (((s[16] != 0) as u32) << 5) | (((s[17] != 0) as u32) << 6);
    let mut stat = [0; 12];
    stat[..4].copy_from_slice(&flags.to_le_bytes());
    stat[4..].copy_from_slice(&s[8..16]);
    (errors, stat)
}

pub unsafe extern "win64" fn ClearCommError(h: HANDLE, errors: *mut u32, stat: *mut u8) -> BOOL {
    if (!errors.is_null() && !guest::writable(errors, 4))
        || (!stat.is_null() && !guest::writable(stat, 12))
    {
        return guest::fail(err::ERROR_NOACCESS);
    }
    let mut buffer = [0; 20];
    finish(issue(h, 27, &[], &mut buffer).and_then(|_| {
        let (codes, fields) = status_fields(&buffer);
        if !errors.is_null() {
            guest::write(errors, &codes.to_le_bytes())?;
        }
        if !stat.is_null() {
            guest::write(stat, &fields)?;
        }
        Ok(())
    }))
}

#[derive(Default)]
struct Settings {
    baud: [u8; 4],
    line: [u8; 3],
    flow: [u8; 16],
    chars: [u8; 6],
}

impl Settings {
    fn decode(d: &[u8; 28]) -> Result<Self, u32> {
        let f = dword(&d[8..]);
        if (f >> 4) & 3 == 3 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        // Exchange DCB bit positions for SERIAL_HANDFLOW. The high bits
        // of both driver words are distinct flow-control options.
        let control = ((f >> 4) & 3) | ((f & 0xc) << 1) | (f & 0x40) | ((f & 0x4000) << 17);
        let replace = ((f >> 8) & 15) | ((f >> 6) & 0xc0) | ((f & 0x80) << 24);
        let mut flow = [0; 16];
        flow[..4].copy_from_slice(&control.to_le_bytes());
        flow[4..8].copy_from_slice(&replace.to_le_bytes());
        flow[8..10].copy_from_slice(&d[14..16]);
        flow[12..14].copy_from_slice(&d[16..18]);
        Ok(Self {
            baud: d[4..8].try_into().unwrap(),
            line: [d[20], d[19], d[18]],
            flow,
            chars: [d[24], d[23], 0, d[25], d[21], d[22]],
        })
    }

    fn encode(&self) -> [u8; 28] {
        let control = dword(&self.flow);
        let replace = dword(&self.flow[4..]);
        let dtr = if control & 3 == 3 {
            0
        } else {
            (control & 3) << 4
        };
        let flags = 1
            | dtr
            | ((control & 0x18) >> 1)
            | (control & 0x40)
            | ((control >> 31) << 14)
            | ((replace & 15) << 8)
            | ((replace & 0xc0) << 6)
            | ((replace >> 31) << 7);
        let mut d = [0; 28];
        d[0] = 28;
        d[4..8].copy_from_slice(&self.baud);
        d[8..12].copy_from_slice(&flags.to_le_bytes());
        d[14..16].copy_from_slice(&self.flow[8..10]);
        d[16..18].copy_from_slice(&self.flow[12..14]);
        d[18..21].copy_from_slice(&[self.line[2], self.line[1], self.line[0]]);
        let [eof, error, _, event, xon, xoff] = self.chars;
        d[21..26].copy_from_slice(&[xon, xoff, error, eof, event]);
        d
    }

    unsafe fn get(h: HANDLE) -> Result<Self, u32> {
        let mut s = Self::default();
        issue(h, 20, &[], &mut s.baud)?;
        issue(h, 21, &[], &mut s.line)?;
        issue(h, 24, &[], &mut s.flow)?;
        issue(h, 22, &[], &mut s.chars)?;
        Ok(s)
    }

    unsafe fn apply(&self, h: HANDLE) -> Result<(), u32> {
        issue(h, 1, &self.baud, &mut [])?;
        issue(h, 3, &self.line, &mut [])?;
        issue(h, 25, &self.flow, &mut [])?;
        issue(h, 23, &self.chars, &mut [])
    }
}

pub unsafe extern "win64" fn GetCommState(h: HANDLE, dcb: *mut u8) -> BOOL {
    if dcb.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    finish(Settings::get(h).and_then(|s| guest::write(dcb, &s.encode())))
}

pub unsafe extern "win64" fn SetCommState(h: HANDLE, dcb: *const u8) -> BOOL {
    if dcb.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    finish(
        guest::read::<28>(dcb)
            .and_then(|d| Settings::decode(&d))
            .and_then(|s| s.apply(h)),
    )
}

pub(super) unsafe fn publish_config(
    config: *mut u8,
    size: *mut u32,
    get: impl FnOnce() -> Result<[u8; 28], u32>,
) -> BOOL {
    if config.is_null() || size.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    let cap = match guest::read::<4>(size.cast()) {
        Ok(b) => u32::from_le_bytes(b),
        Err(e) => return guest::fail(e),
    };
    if cap < 52 {
        return finish(
            guest::write(size, &52u32.to_le_bytes()).and(Err(err::ERROR_INSUFFICIENT_BUFFER)),
        );
    }
    if !guest::writable(size, 4) || !guest::writable(config, 52) {
        return guest::fail(err::ERROR_NOACCESS);
    }
    finish(get().and_then(|dcb| {
        let mut output = [0u8; 52];
        output[0] = 52;
        output[4] = 1;
        output[36] = 1; // PST_RS232
        output[8..36].copy_from_slice(&dcb);
        guest::write(config, &output)?;
        guest::write(size, &52u32.to_le_bytes())
    }))
}

pub unsafe extern "win64" fn GetCommConfig(h: HANDLE, config: *mut u8, size: *mut u32) -> BOOL {
    publish_config(config, size, || Settings::get(h).map(|s| s.encode()))
}

pub unsafe extern "win64" fn SetCommConfig(h: HANDLE, config: *const u8, size: u32) -> BOOL {
    if size < 52 || config.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    SetCommState(h, config.wrapping_add(8))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn driver_and_dcb_bits_roundtrip_individually() {
        for i in 2..15 {
            let mut d = [0; 28];
            d[0] = 28;
            d[4..8].copy_from_slice(&115200u32.to_le_bytes());
            d[8..12].copy_from_slice(&(1u32 | (1 << i)).to_le_bytes());
            d[14..26].copy_from_slice(&[5, 2, 3, 1, 8, 2, 1, 17, 19, 26, 13, 10]);
            let s = Settings::decode(&d).unwrap();
            assert_eq!(s.chars, [13, 26, 0, 10, 17, 19]);
            assert_eq!(s.encode(), d);
        }
        let mut s = [0; 20];
        s[4] = 0x3f;
        s[16] = 1;
        s[17] = 1;
        for (index, ce) in [16, 8, 2, 1, 4].into_iter().enumerate() {
            s[0] = 1 << index;
            let (errors, fields) = status_fields(&s);
            assert_eq!((errors, fields[0]), (ce, 127));
        }
    }

    #[test]
    fn serial_rejection_preserves_outputs_and_reports_the_first_driver_failure() {
        unsafe {
            let mut d = [0xcc; 28];
            assert_eq!(GetCommState(null_mut(), d.as_mut_ptr()), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(d, [0xcc; 28]);
            assert_eq!(EscapeCommFunction(null_mut(), 10), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            d[8] = 0x30;
            assert_eq!(SetCommState(null_mut(), d.as_ptr()), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }
}
