//! Guest-only pseudoconsole endpoints. See Wine 12.0-rc2
//! dlls/kernelbase/console.c, Jacek Caban, Alexandre Julliard,
//! Eric Pouech, Martin von Loewis, Cameron Heide, Karl Garrison,
//! John Richardson and Marcus Meissner. LGPL-2.1-or-later.
//!
//! Pin both synchronous pipe objects and maintain a real resizable
//! backing buffer. Process attachment through STARTUPINFOEX remains
//! unsupported, so there is no child VT translator or host conhost.

use super::{file, unpack, Screen};
use crate::handles::{self, KObject};
use crate::kernel32::guest;
use crate::thread::defer_lock;
use crate::types::{E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT, S_OK};
use std::sync::{Arc, Mutex};

const E_HANDLE: HRESULT = 0x80070006u32 as i32;
const E_ACCESSDENIED: HRESULT = 0x80070005u32 as i32;

struct Pseudo {
    _input: Arc<file::FileObj>,
    _output: Arc<file::FileObj>,
    screen: Mutex<Screen>,
}
impl KObject for Pseudo {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn type_name(&self) -> &'static str {
        "PseudoConsole"
    }
}

fn endpoint(h: HANDLE, read: bool) -> Result<Arc<file::FileObj>, HRESULT> {
    let f = file::get_file(h).ok_or(E_HANDLE)?;
    if !matches!(f.kind, file::FileKind::Pipe) || f.flags & 0x4000_0000 != 0 {
        return Err(E_INVALIDARG);
    }
    let access = if read { 0x80000001 } else { 0x40000002 };
    if f.access & access == 0 {
        return Err(E_ACCESSDENIED);
    }
    Ok(f)
}

fn fit(screen: &mut Screen, [w, h]: [i32; 2]) -> Result<(), HRESULT> {
    if w <= 0 || h <= 0 {
        return Err(E_INVALIDARG);
    }
    let old = screen.window;
    // Resize the temporary viewport before narrowing. The old cells and
    // cursor survive failed allocations and old viewport is restored.
    screen.window = [0, 0, 0, 0];
    if screen.resize([w, h]).is_err() || screen.materialize().is_err() {
        screen.window = old;
        return Err(E_OUTOFMEMORY);
    }
    screen.window = [0, 0, w - 1, h - 1];
    screen.max_window = [w, h];
    Ok(())
}

pub unsafe extern "win64" fn CreatePseudoConsole(
    size: u32,
    input: HANDLE,
    output: HANDLE,
    flags: u32,
    out: *mut HANDLE,
) -> HRESULT {
    if out.is_null() || flags & !1 != 0 || unpack(size).iter().any(|&n| n <= 0) {
        return E_INVALIDARG;
    }
    if !guest::writable(out, 8) {
        return E_POINTER;
    }
    // PSEUDOCONSOLE_INHERIT_CURSOR requires a bidirectional VT query.
    if flags == 1 {
        return E_NOTIMPL;
    }
    let input = match endpoint(input, true) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let output = match endpoint(output, false) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut screen = Screen::default();
    if let Err(e) = fit(&mut screen, unpack(size)) {
        return e;
    }
    let handle = handles::insert(Arc::new(Pseudo {
        _input: input,
        _output: output,
        screen: Mutex::new(screen),
    }));
    if guest::write(out, &(handle as usize).to_le_bytes()).is_err() {
        handles::close(handle);
        return E_POINTER;
    }
    S_OK
}

pub unsafe extern "win64" fn ResizePseudoConsole(h: HANDLE, size: u32) -> HRESULT {
    let Some(pty) = handles::get_as::<Pseudo>(h) else {
        return E_HANDLE;
    };
    let mut screen = defer_lock(&pty.screen);
    match fit(&mut screen, unpack(size)) {
        Ok(()) => S_OK,
        Err(code) => code,
    }
}

pub unsafe extern "win64" fn ClosePseudoConsole(h: HANDLE) {
    if handles::get_as::<Pseudo>(h).is_some() {
        handles::close(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn endpoints_outlive_original_handles_and_resize_keeps_cells() {
        unsafe {
            let (mut a, mut b, mut c, mut d) = (null_mut(), null_mut(), null_mut(), null_mut());
            assert_eq!(file::CreatePipe(&mut a, &mut b, null_mut(), 0), 1);
            assert_eq!(file::CreatePipe(&mut c, &mut d, null_mut(), 0), 1);
            let input = Arc::downgrade(&file::get_file(a).unwrap());
            let output = Arc::downgrade(&file::get_file(d).unwrap());
            let mut raw = [0xcdu8; 10];
            let slot = raw.as_mut_ptr().add(1).cast::<HANDLE>();
            let size = super::super::pack([32, 12]);
            assert_eq!(CreatePseudoConsole(size, b, d, 0, slot), E_ACCESSDENIED);
            assert_eq!(CreatePseudoConsole(size, a, d, 1, slot), E_NOTIMPL);
            assert_eq!(raw, [0xcd; 10]);
            assert_eq!(CreatePseudoConsole(size, a, d, 0, slot), S_OK);
            let h = slot.read_unaligned();
            assert!(handles::close(a));
            assert!(handles::close(d));
            assert!(input.upgrade().is_some() && output.upgrade().is_some());
            {
                let pty = handles::get_as::<Pseudo>(h).unwrap();
                defer_lock(&pty.screen).cells[0][0] = 65;
                assert_eq!(ResizePseudoConsole(h, 0), E_INVALIDARG);
                assert_eq!(ResizePseudoConsole(h, 0x7fff7fff), E_OUTOFMEMORY);
                assert_eq!(defer_lock(&pty.screen).window_size(), [32, 12]);
                assert_eq!(ResizePseudoConsole(h, super::super::pack([80, 24])), S_OK);
                let screen = defer_lock(&pty.screen);
                assert_eq!(screen.cells[0][0], 65);
                assert_eq!(screen.window_size(), [80, 24]);
            }

            ClosePseudoConsole(h);
            assert!(input.upgrade().is_none() && output.upgrade().is_none());
            assert_eq!(ResizePseudoConsole(h, size), E_HANDLE);
            ClosePseudoConsole(b);
            assert!(handles::close(b));
            assert!(handles::close(c));
            assert_eq!((raw[0], raw[9]), (0xcd, 0xcd));
        }
    }
}
