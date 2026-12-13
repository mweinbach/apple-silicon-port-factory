//! Simple MAPI provider. Exports and SMTP address layout follow Wine
//! 12.0-rc2 dlls/winemapi/{winemapi.spec,main.c} (Owen Rudge for
//! CodeWeavers, LGPL-2.1-or-later). Use the same local sessions, drafts
//! and linked allocator as mapi32. No desktop mail transport is invoked.

use super::mapi32::{self, MapiMessage, MapiRecipDesc, LHANDLE};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::types::{LPSTR, ULONG, ULONG_PTR};
use std::ptr;

pub static ORDINALS: &[(u16, &str)] = &[];
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "MAPIAddress",
        ptr: crate::Ptr(mapi32::MAPIAddress as *const ()),
    },
    crate::Export {
        name: "MAPIDeleteMail",
        ptr: crate::Ptr(mapi32::MAPIDeleteMail as *const ()),
    },
    crate::Export {
        name: "MAPIDetails",
        ptr: crate::Ptr(mapi32::MAPIDetails as *const ()),
    },
    crate::Export {
        name: "MAPIFindNext",
        ptr: crate::Ptr(mapi32::MAPIFindNext as *const ()),
    },
    crate::Export {
        name: "MAPILogon",
        ptr: crate::Ptr(mapi32::MAPILogon as *const ()),
    },
    crate::Export {
        name: "MAPILogoff",
        ptr: crate::Ptr(mapi32::MAPILogoff as *const ()),
    },
    crate::Export {
        name: "MAPIReadMail",
        ptr: crate::Ptr(mapi32::MAPIReadMail as *const ()),
    },
    crate::Export {
        name: "MAPISaveMail",
        ptr: crate::Ptr(mapi32::MAPISaveMail as *const ()),
    },
    crate::Export {
        name: "MAPISendDocuments",
        ptr: crate::Ptr(mapi32::MAPISendDocuments as *const ()),
    },
];

const MAPI_E_FAILURE: ULONG = 2;
const MAPI_E_INSUFFICIENT_MEMORY: ULONG = 5;
const _: () = assert!(size_of::<MapiRecipDesc>() == 40);
const _: () = assert!(size_of::<MapiMessage>() == 96);

pub unsafe extern "win64" fn MAPIResolveName(
    _session: LHANDLE,
    _ui: ULONG_PTR,
    name: LPSTR,
    _flags: ULONG,
    _reserved: ULONG,
    result: *mut *mut MapiRecipDesc,
) -> ULONG {
    if name.is_null()
        || result.is_null()
        || inaccessible(result as usize, size_of::<*mut MapiRecipDesc>(), true).is_some()
    {
        return MAPI_E_FAILURE;
    }
    // Preserve the caller's ANSI bytes, including spaces and non-UTF8 input.
    // Winemapi accepts any nonempty name, even one without an @ sign.
    let Ok(raw) = read_terminated_bytes::<1>(name as usize, 1024 * 1024) else {
        return MAPI_E_FAILURE;
    };
    if raw.is_empty() {
        return MAPI_E_FAILURE;
    }
    const PREFIX: &[u8] = b"SMTP:";
    let len = size_of::<MapiRecipDesc>() + PREFIX.len() + raw.len() + 1;
    let mut allocation = ptr::null_mut();
    if mapi32::MAPIAllocateBuffer(len as ULONG, &mut allocation) != 0 {
        return MAPI_E_INSUFFICIENT_MEMORY;
    }
    let recipient = allocation.cast::<MapiRecipDesc>();
    let address = recipient.add(1).cast::<u8>();
    let display = address.add(PREFIX.len());
    ptr::copy_nonoverlapping(PREFIX.as_ptr(), address, PREFIX.len());
    ptr::copy_nonoverlapping(raw.as_ptr(), display, raw.len());
    display.add(raw.len()).write(0);
    recipient.write_unaligned(MapiRecipDesc {
        ulReserved: 0,
        ulRecipClass: 1, // MAPI_TO
        lpszName: display,
        lpszAddress: address,
        ulEIDSize: 0,
        _pad: 0,
        lpEntryID: ptr::null_mut(),
    });
    result.write_unaligned(recipient);
    0
}

pub unsafe extern "win64" fn MAPISendMail(
    session: LHANDLE,
    ui: ULONG_PTR,
    message: *mut MapiMessage,
    flags: ULONG,
    reserved: ULONG,
) -> ULONG {
    // Wine dlls/winemapi/sendmail.c rejects malformed recipient lists
    // before attempting the desktop transport.
    if message.is_null()
        || inaccessible(message as usize, size_of::<MapiMessage>(), false).is_some()
    {
        return MAPI_E_FAILURE;
    }
    let msg = message.read_unaligned();
    if (msg.nRecipCount != 0 && msg.lpRecips.is_null())
        || (msg.nFileCount != 0 && msg.lpFiles.is_null())
    {
        return MAPI_E_FAILURE;
    }
    mapi32::MAPISendMail(session, ui, message, flags, reserved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[test]
    fn simple_provider_shares_mailbox_but_has_its_own_recipient_format() {
        for alias in EXTRA_EXPORTS {
            let addr = crate::lookup("winemapi.dll", alias.name);
            assert!(addr.is_some());
            assert_eq!(addr, crate::lookup("mapi32.dll", alias.name));
        }
        assert!(crate::lookup("winemapi.dll", "MAPISendMailW").is_none());
        assert!(crate::lookup("winemapi.dll", "MAPIFreeBuffer").is_none());
        unsafe {
            let mut bytes = [0x55u8; 10];
            let out = bytes.as_mut_ptr().add(1).cast::<*mut MapiRecipDesc>();
            assert_eq!(MAPIResolveName(0, 0, ptr::null_mut(), 0, 0, out), 2);
            assert_eq!(MAPIResolveName(0, 0, [0u8].as_mut_ptr(), 0, 0, out), 2);
            assert_eq!(bytes, [0x55; 10]);
            let mut input = *b" A\x8b \0";
            assert_eq!(MAPIResolveName(0, 0, input.as_mut_ptr(), 0, 0, out), 0);
            let recipient = out.read_unaligned();
            assert!(!recipient.is_null());
            let row = recipient.read_unaligned();
            assert_eq!(row.ulRecipClass, 1);
            assert_eq!(row.lpszAddress, recipient.add(1).cast::<u8>());
            assert_eq!(row.lpszName, row.lpszAddress.add(5));
            assert_eq!(
                CStr::from_ptr(row.lpszAddress.cast()).to_bytes(),
                b"SMTP: A\x8b "
            );
            assert_eq!(mapi32::MAPIFreeBuffer(recipient.cast()), 0);
            assert_eq!((bytes[0], bytes[9]), (0x55, 0x55));
            let mut msg: MapiMessage = std::mem::zeroed();
            msg.nRecipCount = 1;
            assert_eq!(MAPISendMail(0, 0, &mut msg, 0, 0), 2);
            msg.nRecipCount = 0;
            assert_eq!(MAPISendMail(0, 0, &mut msg, 0, 0), 26);
        }
    }
}
