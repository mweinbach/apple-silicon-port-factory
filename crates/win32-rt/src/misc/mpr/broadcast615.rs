//! mpr.dll #1 forwards to mprext.dll 26100.1 DoBroadcastSystemMessageWorker
//! (RVA 1590). The third argument is a LUID by value, not a pointer.
use crate::{
    kernel32::guest::read,
    ntdll::RtlUpcaseUnicodeChar,
    teb::set_last_error,
    types::{err, LPCWSTR},
    user32::{message::BroadcastSystemMessageExW, misc, wm},
};

pub(super) unsafe extern "win64" fn drive(local: LPCWSTR, remove: i32, luid: u64) {
    let Ok(first) = read::<2>(local.cast()) else {
        return set_last_error(err::ERROR_NOACCESS);
    };
    let index = RtlUpcaseUnicodeChar(u16::from_le_bytes(first)).wrapping_sub(b'A' as u16);
    if index >= 26 {
        return set_last_error(err::ERROR_INVALID_PARAMETER);
    }
    let mut recipients = 8; // BSM_APPLICATIONS
    let mut info = [32u64, 0, 0, luid];
    let volume = [20u32, 2, 0, 1 << index, 2]; // DBT_DEVTYP_VOLUME, DBTF_NET
    let event = if remove != 0 {
        misc::DBT_DEVICEREMOVECOMPLETE
    } else {
        misc::DBT_DEVICEARRIVAL
    };
    BroadcastSystemMessageExW(
        0x468,
        &mut recipients,
        wm::DEVICECHANGE,
        event,
        volume.as_ptr() as isize,
        info.as_mut_ptr().cast(),
    );
}
