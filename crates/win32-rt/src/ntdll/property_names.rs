//! Legacy propapi.h signatures (ULONG length and NTSTATUS, respectively).
//! The counted form in Microsoft "Names in IStorage" includes U+0005 but
//! excludes the terminator. Reuse the OLE codec for the five-bit mapping.

use super::{STATUS_INVALID_PARAMETER, STATUS_SUCCESS};
use crate::com::Guid;
use crate::misc::coml2::{FmtIdToPropStgName, PropStgNameToFmtId};
use crate::types::NTSTATUS;

const MAX_NAME: usize = 1 + 128_usize.div_ceil(5);

pub unsafe extern "win64" fn RtlGuidToPropertySetName(id: *const Guid, name: *mut u16) -> u32 {
    let mut units = [0u16; MAX_NAME + 1];
    if name.is_null() || FmtIdToPropStgName(id, units.as_mut_ptr()) != 0 {
        return 0;
    }
    let len = units.iter().position(|&u| u == 0).unwrap();
    for (i, &unit) in units[..=len].iter().enumerate() {
        name.add(i).write_unaligned(unit);
    }
    len as u32
}

pub unsafe extern "win64" fn RtlPropertySetNameToGuid(
    count: u32,
    name: *const u16,
    id: *mut Guid,
) -> NTSTATUS {
    let len = count as usize;
    if name.is_null() || id.is_null() || !(1..=MAX_NAME).contains(&len) {
        return STATUS_INVALID_PARAMETER;
    }
    // The caller need not supply a terminator. Do not let the COM string
    // decoder read beyond the count or accept a truncated embedded name.
    let mut units = [0u16; MAX_NAME + 1];
    for (i, unit) in units[..len].iter_mut().enumerate() {
        *unit = name.add(i).read_unaligned();
    }
    if units[0] != 5 || units[..len].contains(&0) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut decoded = Guid::ZERO;
    if PropStgNameToFmtId(units.as_ptr(), &mut decoded) != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    id.write_unaligned(decoded);
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::coml2::{FMTID_DocSummaryInformation, FMTID_UserDefinedProperties};

    #[test]
    fn counted_property_names_handle_unaligned_storage_and_shared_sections() {
        unsafe {
            let mut raw = [0x55u8; 58];
            let name = raw.as_mut_ptr().add(1).cast::<u16>();
            let mut output = [0xa5u8; 18];
            let id = output.as_mut_ptr().add(1).cast::<Guid>();
            let len = RtlGuidToPropertySetName(&FMTID_UserDefinedProperties, name);
            assert_eq!(len, 27);
            assert_eq!((raw[0], raw[55], raw[56], raw[57]), (0x55, 0, 0, 0x55));
            name.add(27).write_unaligned(0xffff);
            assert_eq!(RtlPropertySetNameToGuid(len, name, id), STATUS_SUCCESS);
            assert_eq!(id.read_unaligned(), FMTID_DocSummaryInformation);
            let saved = output;
            name.write_unaligned(4);
            assert_eq!(
                RtlPropertySetNameToGuid(len, name, id),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlPropertySetNameToGuid(u32::MAX, name, id),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlPropertySetNameToGuid(1, std::ptr::null(), id),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(RtlGuidToPropertySetName(std::ptr::null(), name), 0);
            assert_eq!(output, saved);
        }
    }
}
