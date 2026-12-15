//! WinINet 11.00.14393.479 AMD64, PDB 6155424A31CD4323A2682BFC887D29DB1.
//! The Winsock callback now traces entry and exit. It neither opens a
//! connection nor reads the memory addressed by the second argument.

use crate::advapi32::{ClassicLogger, EnablePolicy, TraceMessageVa};
use crate::com::guid;
use std::ffi::c_void;

const CONTROL: [u8; 16] = guid("4e749b6a-667d-4c72-80ef-373ee3246b08").to_bytes();
const MESSAGE: [u8; 16] = guid("c02de742-6e65-3816-3326-019721b6cef9").to_bytes();
static LOGGER: ClassicLogger = ClassicLogger::new();

// WppControlCallback (10ac30) and FastWppCallback (9db98/fddb0) fill
// [0, min(level,6)) with the raw flags. Both sites test bit 3 of slot 3.
fn selected(level: u8, flags: u32) -> bool {
    level >= 4 && flags & 8 != 0
}

// FastWppTraceMessage (16e534) uses 0x2b. Local real-time sessions have no
// sequence mode, so request only GUID, timestamp and system information.
unsafe fn trace(id: u16, pairs: &[usize]) {
    if let Some((logger, ..)) = LOGGER.current().filter(|&(_, l, f)| selected(l, f)) {
        let _ = TraceMessageVa(logger, 0x2a, MESSAGE.as_ptr(), id, pairs.as_ptr().cast());
    }
}

// Ordinal 259, RVA 108d80. WPP_SF_Dq (19a170) writes the DWORD and raw
// pointer without padding. WPP_SF_ (19a10c) has no user data.
pub unsafe extern "win64" fn InternetAutodialCallback(opcode: u32, param: *mut c_void) {
    let saved = crate::teb::last_error();
    // DllMain (29c38) registers the control GUID as its single class.
    if let Err(rc) = LOGGER.register(CONTROL, CONTROL, EnablePolicy::Latest) {
        log::warn!("wininet: WPP registration failed with {rc}");
    }
    trace(
        0x13,
        &[
            &opcode as *const _ as usize,
            4,
            &param as *const _ as usize,
            8,
            0,
            0,
        ],
    );
    trace(0x14, &[0, 0]);
    crate::teb::set_last_error(saved);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_wpp_level_zero_and_zero_flags_are_not_wildcards() {
        assert!(!selected(0, u32::MAX));
        assert!(!selected(3, 8));
        assert!(!selected(4, 0));
        assert!(selected(4, 8));
        assert!(selected(255, 0x18));
    }
}
