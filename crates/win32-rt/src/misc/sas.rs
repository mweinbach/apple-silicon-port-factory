// Ported from Wine 11.23 dlls/sas/ (LGPL-2.1-or-later)

//! `sas.dll`: Windows Secure Attention Sequence (`SendSAS`).

use crate::types::{err, BOOL, FALSE};
use std::sync::atomic::{AtomicU64, Ordering};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

static SAS_CALL_COUNT: AtomicU64 = AtomicU64::new(0);

/// Simulate a Secure Attention Sequence (Ctrl+Alt+Del).
///
/// On macOS/iOS there is no Windows Winlogon SAS desktop; this records the
/// invocation and returns cleanly with `ERROR_SUCCESS`.
pub unsafe extern "win64" fn SendSAS(as_user: BOOL) {
    SAS_CALL_COUNT.fetch_add(1, Ordering::Relaxed);
    log::debug!("sas!SendSAS(as_user={})", as_user != FALSE);
    crate::teb::set_last_error(err::ERROR_SUCCESS);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::TRUE;

    #[test]
    fn exports_present_in_sas_table() {
        assert!(crate::lookup("sas.dll", "SendSAS").is_some());
        let before = SAS_CALL_COUNT.load(Ordering::Acquire);
        unsafe {
            SendSAS(TRUE);
            SendSAS(FALSE);
        }
        assert!(SAS_CALL_COUNT.load(Ordering::Acquire) >= before + 2);
        assert_eq!(crate::teb::last_error(), err::ERROR_SUCCESS);
    }
}
