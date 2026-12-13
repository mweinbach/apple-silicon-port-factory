//! Absolute and self-relative Win64 security descriptors in guest memory.
//! Adapted from Wine 12.0-rc2 dlls/kernelbase/security.c, dlls/ntdll/sec.c,
//! include/{winnt,winbase,winternl}.h, dlls/advapi32/tests/security.c and
//! dlls/ntdll/tests/rtl.c. Copyright 1996-1998 Marcus Meissner, 1999-2000
//! Juergen Schmied, 2003 CodeWeavers Inc. (Ulrich Czekalla), 2006 Robert Reif,
//! 2004 Mike McCormack, 2011 Dmitry Timoshkov, 2003 Thomas Mertes and
//! 2025 Zhiyi Zhang for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    acl::acl_size, err, ERROR_INVALID_PARAMETER, ERROR_INVALID_SECURITY_DESCR, SE_DACL_DEFAULTED,
    SE_DACL_PRESENT, SE_GROUP_DEFAULTED, SE_OWNER_DEFAULTED, SE_SACL_DEFAULTED, SE_SACL_PRESENT,
    SE_SELF_RELATIVE,
};
use crate::kernel32::memory::inaccessible;
use crate::ntdll::{
    ntstatus_to_win32, STATUS_BAD_DESCRIPTOR_FORMAT, STATUS_BUFFER_TOO_SMALL,
    STATUS_INVALID_PARAMETER, STATUS_INVALID_SECURITY_DESCR, STATUS_NO_MEMORY, STATUS_SUCCESS,
    STATUS_UNKNOWN_REVISION,
};
use crate::types::{BOOL, FALSE, NTSTATUS, TRUE};
use crate::{crash, heap};
use std::ptr::{self, null, null_mut};

const SE_RM_CONTROL_VALID: u16 = 0x4000;
const IMMUTABLE: u16 = SE_OWNER_DEFAULTED
    | SE_GROUP_DEFAULTED
    | SE_DACL_PRESENT
    | SE_DACL_DEFAULTED
    | SE_SACL_PRESENT
    | SE_SACL_DEFAULTED
    | SE_RM_CONTROL_VALID
    | SE_SELF_RELATIVE;

// Four bytes of state followed by four DWORD offsets, or by four aligned
// 64-bit pointers. The guest descriptor itself may start at any address.
const RELATIVE_SIZE: usize = 20;
const ABSOLUTE_SIZE: usize = 40;
const OWNER: usize = 0;
const GROUP: usize = 1;
const SACL: usize = 2;
const DACL: usize = 3;
const PRESENT: [u16; 4] = [0, 0, SE_SACL_PRESENT, SE_DACL_PRESENT];
const DEFAULTED: [u16; 4] = [
    SE_OWNER_DEFAULTED,
    SE_GROUP_DEFAULTED,
    SE_SACL_DEFAULTED,
    SE_DACL_DEFAULTED,
];

fn win32(status: NTSTATUS) -> BOOL {
    if status == STATUS_SUCCESS {
        TRUE
    } else {
        err(ntstatus_to_win32(status as u32), FALSE)
    }
}

fn writable_bytes(out: *mut u8, len: usize) -> bool {
    !out.is_null() && inaccessible(out as usize, len, true).is_none()
}

fn writable<T>(out: *mut T) -> bool {
    writable_bytes(out.cast(), std::mem::size_of::<T>())
}

fn read<const N: usize>(addr: *const u8) -> Result<[u8; N], NTSTATUS> {
    let mut bytes = [0; N];
    if inaccessible(addr as usize, N, false).is_none() && crash::safe_read(addr as u64, &mut bytes)
    {
        Ok(bytes)
    } else {
        Err(STATUS_INVALID_SECURITY_DESCR)
    }
}

#[derive(Clone, Copy)]
struct Header {
    base: *const u8,
    sbz1: u8,
    control: u16,
}

impl Header {
    fn read(base: *const u8) -> Result<Self, NTSTATUS> {
        if base.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let [revision, sbz1, lo, hi] = read(base)?;
        if revision != 1 {
            return Err(STATUS_UNKNOWN_REVISION);
        }
        Ok(Self {
            base,
            sbz1,
            control: u16::from_le_bytes([lo, hi]),
        })
    }

    fn relative(self) -> bool {
        self.control & SE_SELF_RELATIVE != 0
    }

    fn present(self, index: usize) -> bool {
        PRESENT[index] == 0 || self.control & PRESENT[index] != 0
    }

    // The getters return borrowed addresses. They must not walk an absent ACL,
    // even if disabling that ACL left its old pointer in the descriptor.
    fn field(self, index: usize) -> Result<*const u8, NTSTATUS> {
        if !self.present(index) {
            return Ok(null());
        }
        if !self.relative() {
            return Ok(
                usize::from_le_bytes(read(self.base.wrapping_add(8 + index * 8))?) as *const u8,
            );
        }
        let offset = u32::from_le_bytes(read(self.base.wrapping_add(4 + index * 4))?) as usize;
        if offset == 0 {
            return Ok(null());
        }
        // RtlCreateAcl retains the byte capacity, and Wine packs a subsequent
        // DACL directly after it even when the SACL has an odd-sized tail.
        if offset < RELATIVE_SIZE
            || (index < SACL && offset % 4 != 0)
            || (self.base as usize).checked_add(offset).is_none()
        {
            return Err(STATUS_INVALID_SECURITY_DESCR);
        }
        Ok(self.base.wrapping_add(offset))
    }
}

pub(crate) unsafe fn create(sd: *mut u8, revision: u32) -> NTSTATUS {
    if revision != 1 {
        return STATUS_UNKNOWN_REVISION;
    }
    if !writable_bytes(sd, ABSOLUTE_SIZE) {
        return STATUS_INVALID_PARAMETER;
    }
    sd.write_bytes(0, ABSOLUTE_SIZE);
    sd.write(1);
    STATUS_SUCCESS
}

pub(crate) unsafe fn get_control(sd: *const u8, control: *mut u16, revision: *mut u32) -> NTSTATUS {
    if sd.is_null() || !writable(control) || !writable(revision) {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok([rev, _, lo, hi]) = read(sd) else {
        return STATUS_INVALID_SECURITY_DESCR;
    };
    revision.write_unaligned(rev.into());
    if rev != 1 {
        return STATUS_UNKNOWN_REVISION;
    }
    control.write_unaligned(u16::from_le_bytes([lo, hi]));
    STATUS_SUCCESS
}

pub(crate) unsafe fn set_control(sd: *mut u8, mask: u16, bits: u16) -> NTSTATUS {
    if (mask | bits) & IMMUTABLE != 0 || !writable_bytes(sd, 4) {
        return STATUS_INVALID_PARAMETER;
    }
    let header = match Header::read(sd) {
        Ok(header) => header,
        Err(status) => return status,
    };
    sd.add(2)
        .cast::<u16>()
        .write_unaligned((header.control & !mask) | (bits & mask));
    STATUS_SUCCESS
}

unsafe fn get_field(
    sd: *const u8,
    index: usize,
    present: *mut u8,
    out: *mut *mut u8,
    defaulted: *mut u8,
) -> NTSTATUS {
    if !writable(out) || !writable(defaulted) || (index >= SACL && !writable(present)) {
        return STATUS_INVALID_PARAMETER;
    }
    let header = match Header::read(sd) {
        Ok(header) => header,
        Err(status) => return status,
    };
    let value = match header.field(index) {
        Ok(value) => value,
        Err(status) => return status,
    };
    if index >= SACL {
        present.write(header.present(index) as u8);
        // The NT SACL getter only fills in these two outputs when present.
        if index == SACL && !header.present(index) {
            return STATUS_SUCCESS;
        }
    }
    out.write_unaligned(value.cast_mut());
    defaulted.write((header.present(index) && header.control & DEFAULTED[index] != 0) as u8);
    STATUS_SUCCESS
}

unsafe fn set_field(
    sd: *mut u8,
    index: usize,
    present: u8,
    value: *const u8,
    defaulted: u8,
) -> NTSTATUS {
    let header = match Header::read(sd) {
        Ok(header) => header,
        Err(status) => return status,
    };
    if header.relative() {
        return STATUS_INVALID_SECURITY_DESCR;
    }
    if !writable_bytes(sd, ABSOLUTE_SIZE) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut control = header.control;
    if present == 0 {
        control &= !PRESENT[index];
    } else {
        sd.add(8 + index * 8)
            .cast::<*const u8>()
            .write_unaligned(value);
        control = (control | PRESENT[index]) & !DEFAULTED[index];
        if defaulted != 0 {
            control |= DEFAULTED[index];
        }
    }
    sd.add(2).cast::<u16>().write_unaligned(control);
    STATUS_SUCCESS
}

pub(crate) unsafe fn get_sid(
    sd: *const u8,
    out: *mut *mut u8,
    defaulted: *mut u8,
    group: bool,
) -> NTSTATUS {
    get_field(
        sd,
        if group { GROUP } else { OWNER },
        null_mut(),
        out,
        defaulted,
    )
}

pub(crate) unsafe fn set_sid(
    sd: *mut u8,
    value: *const u8,
    defaulted: u8,
    group: bool,
) -> NTSTATUS {
    set_field(sd, if group { GROUP } else { OWNER }, 1, value, defaulted)
}

pub(crate) unsafe fn get_acl(
    sd: *const u8,
    present: *mut u8,
    out: *mut *mut u8,
    defaulted: *mut u8,
    sacl: bool,
) -> NTSTATUS {
    get_field(sd, if sacl { SACL } else { DACL }, present, out, defaulted)
}

pub(crate) unsafe fn set_acl(
    sd: *mut u8,
    present: u8,
    value: *const u8,
    defaulted: u8,
    sacl: bool,
) -> NTSTATUS {
    set_field(
        sd,
        if sacl { SACL } else { DACL },
        present,
        value,
        defaulted,
    )
}

// All conversion and copy operations take one validated snapshot before
// touching the destination. Both SID and ACL lengths are intrinsically bounded.
#[derive(Clone, Copy)]
enum ReadMode {
    Whole,
    BoundedRelative(usize),
    Private(u32),
}

struct Snapshot {
    sbz1: u8,
    control: u16,
    offsets: [usize; 4],
    data: [Vec<u8>; 4],
}

impl Snapshot {
    fn read(header: Header, mode: ReadMode) -> Result<Self, NTSTATUS> {
        let header_size = if header.relative() {
            RELATIVE_SIZE
        } else {
            ABSOLUTE_SIZE
        };
        if inaccessible(header.base as usize, header_size, false).is_some() {
            return Err(STATUS_INVALID_SECURITY_DESCR);
        }

        // Private queries rebuild only the selected default/presence bits,
        // leaving all unrequested field pointers untouched.
        let (sbz1, mut control) = match mode {
            ReadMode::Private(_) => (0, 0),
            _ => (header.sbz1, header.control),
        };
        let mut offsets = [0; 4];
        let mut next = RELATIVE_SIZE;
        let mut data: [Vec<u8>; 4] = Default::default();
        for index in 0..4 {
            if let ReadMode::Private(info) = mode {
                // SECURITY_INFORMATION orders DACL before SACL, unlike the descriptor.
                const INFORMATION: [u32; 4] = [1, 2, 8, 4];
                if info & INFORMATION[index] == 0 || !header.present(index) {
                    continue;
                }
                control |= header.control & (PRESENT[index] | DEFAULTED[index]);
            }
            let field = header.field(index)?;
            if field.is_null() {
                continue;
            }
            // Preserve offsets when copying a relative source. Newly
            // serialized and filtered data is packed from the header onward.
            offsets[index] = if control & SE_SELF_RELATIVE != 0 {
                field as usize - header.base as usize
            } else {
                next
            };
            let available = if let ReadMode::BoundedRelative(bound) = mode {
                let offset = offsets[index];
                if offset % 4 != 0 {
                    return Err(STATUS_INVALID_SECURITY_DESCR);
                }
                bound
                    .checked_sub(offset)
                    .ok_or(STATUS_INVALID_SECURITY_DESCR)?
            } else {
                usize::MAX
            };
            if available < 8 {
                return Err(STATUS_INVALID_SECURITY_DESCR);
            }
            let prefix = read::<8>(field)?;
            let len = if index >= SACL {
                u16::from_le_bytes([prefix[2], prefix[3]]) as usize
            } else {
                if prefix[0] != 1 || prefix[1] > 15 {
                    return Err(STATUS_INVALID_SECURITY_DESCR);
                }
                8 + 4 * prefix[1] as usize
            };
            if len < 8 || len > available || inaccessible(field as usize, len, false).is_some() {
                return Err(STATUS_INVALID_SECURITY_DESCR);
            }
            let mut bytes = vec![0; len];
            if !crash::safe_read(field as u64, &mut bytes) || bytes[..8] != prefix {
                return Err(STATUS_INVALID_SECURITY_DESCR);
            }
            if index >= SACL && unsafe { acl_size(bytes.as_ptr()) } != Some(len) {
                return Err(STATUS_INVALID_SECURITY_DESCR);
            }
            next += len;
            data[index] = bytes;
        }
        Ok(Self {
            sbz1,
            control,
            offsets,
            data,
        })
    }

    fn payload_size(&self) -> usize {
        self.data.iter().map(Vec::len).sum()
    }

    unsafe fn write_sized(&self, dest: *mut u8, size: *mut u32) -> NTSTATUS {
        let required = (RELATIVE_SIZE + self.payload_size()) as u32;
        if size.read_unaligned() < required {
            size.write_unaligned(required);
            return STATUS_BUFFER_TOO_SMALL;
        }
        self.write_relative(dest)
    }

    unsafe fn write_relative(&self, dest: *mut u8) -> NTSTATUS {
        let total = RELATIVE_SIZE + self.payload_size();
        if !writable_bytes(dest, total) {
            return STATUS_INVALID_PARAMETER;
        }
        // A sparse relative source could place a component beyond the
        // size reported to the caller. Reject it before any output write.
        if self
            .offsets
            .iter()
            .zip(&self.data)
            .any(|(&offset, bytes)| offset + bytes.len() > total)
        {
            return STATUS_INVALID_SECURITY_DESCR;
        }
        dest.write(1);
        dest.add(1).write(self.sbz1);
        dest.add(2)
            .cast::<u16>()
            .write_unaligned(self.control | SE_SELF_RELATIVE);
        for (i, bytes) in self.data.iter().enumerate() {
            dest.add(4 + 4 * i)
                .cast::<u32>()
                .write_unaligned(self.offsets[i] as u32);
            if !bytes.is_empty() {
                ptr::copy_nonoverlapping(bytes.as_ptr(), dest.add(self.offsets[i]), bytes.len());
            }
        }
        STATUS_SUCCESS
    }

    unsafe fn write_absolute(&self, dest: *mut u8, buffers: [*mut u8; 4]) {
        dest.write_bytes(0, ABSOLUTE_SIZE);
        dest.write(1);
        dest.add(1).write(self.sbz1);
        dest.add(2)
            .cast::<u16>()
            .write_unaligned(self.control & !SE_SELF_RELATIVE);
        for (i, bytes) in self.data.iter().enumerate() {
            if !bytes.is_empty() {
                ptr::copy_nonoverlapping(bytes.as_ptr(), buffers[i], bytes.len());
                dest.add(8 + 8 * i)
                    .cast::<*mut u8>()
                    .write_unaligned(buffers[i]);
            }
        }
    }
}

/// Returns owned bytes in descriptor order (owner SID, primary group SID,
/// SACL, DACL). Presence bits distinguish absent ACLs from present NULL ACLs.
pub(super) fn read_parts(sd: *const u8) -> Option<(u16, [Vec<u8>; 4])> {
    let snapshot = Snapshot::read(Header::read(sd).ok()?, ReadMode::Whole).ok()?;
    Some((snapshot.control, snapshot.data))
}

pub(crate) unsafe fn valid(sd: *const u8) -> u8 {
    read_parts(sd).is_some() as u8
}

pub(crate) unsafe fn valid_relative(sd: *const u8, size: u32, required: u32) -> u8 {
    if size < RELATIVE_SIZE as u32 {
        return 0;
    }
    let Ok(header) = Header::read(sd) else {
        return 0;
    };
    if !header.relative() {
        return 0;
    }
    let Ok(snapshot) = Snapshot::read(header, ReadMode::BoundedRelative(size as usize)) else {
        return 0;
    };
    // OWNER_SECURITY_INFORMATION and GROUP_SECURITY_INFORMATION require
    // corresponding SIDs. An absent or NULL ACL is a valid representation.
    ((required & 1 == 0 || !snapshot.data[OWNER].is_empty())
        && (required & 2 == 0 || !snapshot.data[GROUP].is_empty())) as u8
}

pub(crate) unsafe fn length(sd: *const u8) -> u32 {
    let Ok(header) = Header::read(sd) else {
        return 0;
    };
    let Ok(snapshot) = Snapshot::read(header, ReadMode::Whole) else {
        return 0;
    };
    let size = if header.relative() {
        RELATIVE_SIZE
    } else {
        ABSOLUTE_SIZE
    };
    (size + snapshot.payload_size()) as u32
}

pub(crate) unsafe fn make_relative(
    sd: *const u8,
    dest: *mut u8,
    size: *mut u32,
    require_absolute: bool,
) -> NTSTATUS {
    if !writable(size) {
        return STATUS_INVALID_PARAMETER;
    }
    let header = match Header::read(sd) {
        Ok(header) => header,
        Err(status) => return status,
    };
    if require_absolute && header.relative() {
        return STATUS_BAD_DESCRIPTOR_FORMAT;
    }
    let snapshot = match Snapshot::read(header, ReadMode::Whole) {
        Ok(snapshot) => snapshot,
        Err(status) => return status,
    };
    snapshot.write_sized(dest, size)
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn make_absolute(
    sd: *const u8,
    dest: *mut u8,
    size: *mut u32,
    dacl: *mut u8,
    dacl_size: *mut u32,
    sacl: *mut u8,
    sacl_size: *mut u32,
    owner: *mut u8,
    owner_size: *mut u32,
    group: *mut u8,
    group_size: *mut u32,
) -> NTSTATUS {
    let sizes = [size, owner_size, group_size, sacl_size, dacl_size];
    if !sizes.iter().copied().all(writable) {
        return STATUS_INVALID_PARAMETER;
    }
    let header = match Header::read(sd) {
        Ok(header) => header,
        Err(status) => return status,
    };
    if !header.relative() {
        return STATUS_INVALID_PARAMETER;
    }
    let snapshot = match Snapshot::read(header, ReadMode::Whole) {
        Ok(snapshot) => snapshot,
        Err(status) => return status,
    };
    let lengths = std::iter::once(ABSOLUTE_SIZE).chain(snapshot.data.iter().map(Vec::len));
    let mut too_small = false;
    for (size, needed) in sizes.into_iter().zip(lengths) {
        if size.read_unaligned() < needed as u32 {
            size.write_unaligned(needed as u32);
            too_small = true;
        }
    }
    if too_small {
        return STATUS_BUFFER_TOO_SMALL;
    }
    let buffers = [owner, group, sacl, dacl];
    if !writable_bytes(dest, ABSOLUTE_SIZE)
        || buffers
            .iter()
            .zip(&snapshot.data)
            .any(|(&p, data)| !data.is_empty() && !writable_bytes(p, data.len()))
    {
        return STATUS_INVALID_PARAMETER;
    }
    snapshot.write_absolute(dest, buffers);
    STATUS_SUCCESS
}

pub(crate) unsafe fn copy_descriptor(src: *const u8, dest: *mut u8) -> NTSTATUS {
    let snapshot = match Header::read(src).and_then(|h| Snapshot::read(h, ReadMode::Whole)) {
        Ok(snapshot) => snapshot,
        Err(status) => return status,
    };
    if snapshot.control & SE_SELF_RELATIVE != 0 {
        return snapshot.write_relative(dest);
    }
    if !writable_bytes(dest, ABSOLUTE_SIZE) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut buffers = [null_mut(); 4];
    for (i, bytes) in snapshot.data.iter().enumerate() {
        if !bytes.is_empty() {
            buffers[i] = heap::alloc(bytes.len(), false).cast::<u8>();
            if buffers[i].is_null() {
                for buffer in buffers.into_iter().filter(|p| !p.is_null()) {
                    heap::free(buffer.cast());
                }
                return STATUS_NO_MEMORY;
            }
        }
    }
    snapshot.write_absolute(dest, buffers);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn InitializeSecurityDescriptor(sd: *mut u8, revision: u32) -> BOOL {
    win32(create(sd, revision))
}

pub unsafe extern "win64" fn GetSecurityDescriptorControl(
    sd: *const u8,
    control: *mut u16,
    revision: *mut u32,
) -> BOOL {
    win32(get_control(sd, control, revision))
}

pub unsafe extern "win64" fn SetSecurityDescriptorControl(
    sd: *mut u8,
    mask: u16,
    bits: u16,
) -> BOOL {
    win32(set_control(sd, mask, bits))
}

// Win32 LPBOOLs are four bytes. NT PBOOLEANs are a single byte.
unsafe fn get_sid_win32(
    sd: *const u8,
    out: *mut *mut u8,
    defaulted: *mut BOOL,
    group: bool,
) -> BOOL {
    if !writable(defaulted) {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let mut flag = 0;
    let status = get_sid(sd, out, &mut flag, group);
    if status == STATUS_SUCCESS {
        defaulted.write_unaligned(flag.into());
    }
    win32(status)
}

pub unsafe extern "win64" fn GetSecurityDescriptorOwner(
    sd: *const u8,
    owner: *mut *mut u8,
    defaulted: *mut BOOL,
) -> BOOL {
    get_sid_win32(sd, owner, defaulted, false)
}

pub unsafe extern "win64" fn GetSecurityDescriptorGroup(
    sd: *const u8,
    group: *mut *mut u8,
    defaulted: *mut BOOL,
) -> BOOL {
    get_sid_win32(sd, group, defaulted, true)
}

pub unsafe extern "win64" fn SetSecurityDescriptorOwner(
    sd: *mut u8,
    owner: *const u8,
    defaulted: BOOL,
) -> BOOL {
    win32(set_sid(sd, owner, (defaulted != FALSE) as u8, false))
}

pub unsafe extern "win64" fn SetSecurityDescriptorGroup(
    sd: *mut u8,
    group: *const u8,
    defaulted: BOOL,
) -> BOOL {
    win32(set_sid(sd, group, (defaulted != FALSE) as u8, true))
}

unsafe fn get_acl_win32(
    sd: *const u8,
    present: *mut BOOL,
    out: *mut *mut u8,
    defaulted: *mut BOOL,
    sacl: bool,
) -> BOOL {
    if !writable(present) || !writable(defaulted) {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let (mut has_acl, mut is_default) = (0, 0);
    let status = get_acl(sd, &mut has_acl, out, &mut is_default, sacl);
    if status == STATUS_SUCCESS {
        present.write_unaligned(has_acl.into());
        defaulted.write_unaligned(is_default.into());
    }
    win32(status)
}

pub unsafe extern "win64" fn GetSecurityDescriptorDacl(
    sd: *const u8,
    present: *mut BOOL,
    dacl: *mut *mut u8,
    defaulted: *mut BOOL,
) -> BOOL {
    get_acl_win32(sd, present, dacl, defaulted, false)
}

pub unsafe extern "win64" fn GetSecurityDescriptorSacl(
    sd: *const u8,
    present: *mut BOOL,
    sacl: *mut *mut u8,
    defaulted: *mut BOOL,
) -> BOOL {
    get_acl_win32(sd, present, sacl, defaulted, true)
}

pub unsafe extern "win64" fn SetSecurityDescriptorDacl(
    sd: *mut u8,
    present: BOOL,
    dacl: *const u8,
    defaulted: BOOL,
) -> BOOL {
    win32(set_acl(
        sd,
        (present != FALSE) as u8,
        dacl,
        (defaulted != FALSE) as u8,
        false,
    ))
}

pub unsafe extern "win64" fn SetSecurityDescriptorSacl(
    sd: *mut u8,
    present: BOOL,
    sacl: *const u8,
    defaulted: BOOL,
) -> BOOL {
    win32(set_acl(
        sd,
        (present != FALSE) as u8,
        sacl,
        (defaulted != FALSE) as u8,
        true,
    ))
}

pub unsafe extern "win64" fn IsValidSecurityDescriptor(sd: *const u8) -> BOOL {
    if valid(sd) == 0 {
        return err(ERROR_INVALID_SECURITY_DESCR, FALSE);
    }
    TRUE
}

pub unsafe extern "win64" fn GetSecurityDescriptorLength(sd: *const u8) -> u32 {
    length(sd)
}

pub unsafe extern "win64" fn MakeSelfRelativeSD(
    absolute: *const u8,
    relative: *mut u8,
    size: *mut u32,
) -> BOOL {
    // Windows rejects a relative input here (advapi32/tests/security.c),
    // unlike the more permissive NT RtlMakeSelfRelativeSD entry point.
    win32(make_relative(absolute, relative, size, true))
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn MakeAbsoluteSD(
    relative: *const u8,
    absolute: *mut u8,
    size: *mut u32,
    dacl: *mut u8,
    dacl_size: *mut u32,
    sacl: *mut u8,
    sacl_size: *mut u32,
    owner: *mut u8,
    owner_size: *mut u32,
    group: *mut u8,
    group_size: *mut u32,
) -> BOOL {
    win32(make_absolute(
        relative, absolute, size, dacl, dacl_size, sacl, sacl_size, owner, owner_size, group,
        group_size,
    ))
}

// GetPrivateObjectSecurity selects data from a private descriptor supplied
// by the caller. No kernel object, host identity or access check is involved.
pub(crate) unsafe fn query_private(
    sd: *const u8,
    info: u32,
    dest: *mut u8,
    capacity: u32,
    size: *mut u32,
    nt: bool,
) -> NTSTATUS {
    if !writable(size) || info & !0x0f != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let snapshot = match Header::read(sd).and_then(|h| Snapshot::read(h, ReadMode::Private(info))) {
        Ok(snapshot) => snapshot,
        Err(status) => return status,
    };
    if nt {
        // RtlQuerySecurityObject reports the actual serialized length on
        // success. Wine's Win32 wrapper instead preserves the supplied size.
        let needed = (RELATIVE_SIZE + snapshot.payload_size()) as u32;
        size.write_unaligned(needed);
        if dest.is_null() || capacity < needed {
            return STATUS_BUFFER_TOO_SMALL;
        }
        snapshot.write_relative(dest)
    } else {
        size.write_unaligned(capacity);
        snapshot.write_sized(dest, size)
    }
}

pub unsafe extern "win64" fn GetPrivateObjectSecurity(
    sd: *const u8,
    info: u32,
    dest: *mut u8,
    capacity: u32,
    size: *mut u32,
) -> BOOL {
    win32(query_private(sd, info, dest, capacity, size, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb;

    static OWNER_BYTES: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
    static GROUP_BYTES: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 33, 2, 0, 0];
    static SACL_BYTES: [u8; 8] = [2, 0, 8, 0, 0, 0, 0, 0];
    static DACL_BYTES: [u8; 12] = [4, 0, 12, 0, 0, 0, 0, 0, 0xda, 0xca, 0xfe, 0x42];

    #[test]
    fn win64_descriptor_export_types() {
        type Data = *const u8;
        type Buffer = *mut u8;
        type Size = *mut u32;
        type Flag = *mut BOOL;
        type Out = *mut Buffer;
        macro_rules! check {
            ($name:ident, ($($arg:ty),*) -> $ret:ty) => {{
                let typed: unsafe extern "win64" fn($($arg),*) -> $ret = $name;
                let export = crate::advapi32::EXPORTS.iter()
                    .find(|item| item.name == stringify!($name))
                    .expect(stringify!($name));
                assert_eq!(export.ptr.0, typed as *const (), stringify!($name));
            }};
        }
        check!(GetPrivateObjectSecurity, (Data, u32, Buffer, u32, Size) -> BOOL);
        check!(InitializeSecurityDescriptor, (Buffer, u32) -> BOOL);
        check!(GetSecurityDescriptorControl, (Data, *mut u16, Size) -> BOOL);
        check!(SetSecurityDescriptorControl, (Buffer, u16, u16) -> BOOL);
        check!(GetSecurityDescriptorOwner, (Data, Out, Flag) -> BOOL);
        check!(GetSecurityDescriptorGroup, (Data, Out, Flag) -> BOOL);
        check!(SetSecurityDescriptorOwner, (Buffer, Data, BOOL) -> BOOL);
        check!(SetSecurityDescriptorGroup, (Buffer, Data, BOOL) -> BOOL);
        check!(GetSecurityDescriptorDacl, (Data, Flag, Out, Flag) -> BOOL);
        check!(GetSecurityDescriptorSacl, (Data, Flag, Out, Flag) -> BOOL);
        check!(SetSecurityDescriptorDacl, (Buffer, BOOL, Data, BOOL) -> BOOL);
        check!(SetSecurityDescriptorSacl, (Buffer, BOOL, Data, BOOL) -> BOOL);
        check!(IsValidSecurityDescriptor, (Data) -> BOOL);
        check!(GetSecurityDescriptorLength, (Data) -> u32);
        check!(MakeSelfRelativeSD, (Data, Buffer, Size) -> BOOL);
        check!(MakeAbsoluteSD, (Data, Buffer, Size, Buffer, Size, Buffer, Size, Buffer, Size, Buffer, Size) -> BOOL);
    }

    #[test]
    fn revision_and_control_bits_preserve_neighbors_and_last_error() {
        unsafe {
            let mut bytes = [0x5au8; 42];
            let sd = bytes.as_mut_ptr().add(1);
            let mut outputs = [0xccu8; 8];
            let flags = outputs.as_mut_ptr().add(1).cast::<u16>();
            let revision = outputs.as_mut_ptr().add(3).cast::<u32>();
            assert_eq!(InitializeSecurityDescriptor(sd, 2), FALSE);
            assert_eq!(teb::last_error(), 1305);
            assert_eq!(bytes, [0x5au8; 42]);
            assert_eq!(GetSecurityDescriptorControl(sd, flags, revision), FALSE);
            assert_eq!(teb::last_error(), 1305);
            assert_eq!(revision.read_unaligned(), 0x5a);
            assert_eq!(flags.read_unaligned(), 0xcccc);
            assert_eq!(InitializeSecurityDescriptor(sd, 1), TRUE);
            assert_eq!(bytes[1], 1);
            assert!(bytes[2..41].iter().all(|b| *b == 0));
            assert_eq!(GetSecurityDescriptorLength(sd), 40);
            for bit in 0..16 {
                let mask = 1 << bit;
                teb::set_last_error(0x12345678);
                if (mask & 0x3fc0) != 0 {
                    assert_eq!(SetSecurityDescriptorControl(sd, mask, mask), TRUE);
                    assert_eq!(teb::last_error(), 0x12345678);
                    assert_eq!(GetSecurityDescriptorControl(sd, flags, revision), TRUE);
                    assert_eq!(flags.read_unaligned(), mask);
                    assert_eq!(SetSecurityDescriptorControl(sd, mask, 0), TRUE);
                } else {
                    assert_eq!(SetSecurityDescriptorControl(sd, mask, 0), FALSE);
                    assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
                    assert_eq!(
                        SetSecurityDescriptorControl(sd, 0x1000, mask | 0x1000),
                        FALSE
                    );
                    assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
                }
                assert_eq!(GetSecurityDescriptorControl(sd, flags, revision), TRUE);
                assert_eq!(flags.read_unaligned(), 0);
                assert_eq!(revision.read_unaligned(), 1);
            }
            assert_eq!((outputs[0], outputs[7]), (0xcc, 0xcc));
            assert_eq!((bytes[0], bytes[41]), (0x5a, 0x5a));
            assert_eq!(GetSecurityDescriptorControl(sd, flags, null_mut()), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn getters_borrow_sids_and_distinguish_absent_and_null_acls() {
        unsafe {
            let mut absolute = [0xcc; 42];
            let sd = absolute.as_mut_ptr().add(1);
            let mut outputs = [0x55u8; 18];
            let present = outputs.as_mut_ptr().add(1).cast::<BOOL>();
            let out = outputs.as_mut_ptr().add(5).cast::<*mut u8>();
            let defaulted = outputs.as_mut_ptr().add(13).cast::<BOOL>();
            assert_eq!(InitializeSecurityDescriptor(sd, 1), TRUE);
            assert_eq!(GetSecurityDescriptorOwner(sd, out, defaulted), TRUE);
            assert!(out.read_unaligned().is_null());
            assert_eq!(defaulted.read_unaligned(), FALSE);
            let mut owner = [0; 13];
            owner[1..].copy_from_slice(&OWNER_BYTES);
            let sid = owner.as_mut_ptr().add(1);
            assert_eq!(SetSecurityDescriptorOwner(sd, sid, TRUE), TRUE);
            assert_eq!(
                SetSecurityDescriptorGroup(sd, GROUP_BYTES.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(GetSecurityDescriptorOwner(sd, out, defaulted), TRUE);
            assert_eq!(out.read_unaligned(), sid);
            assert_eq!(defaulted.read_unaligned(), TRUE);
            assert_eq!(GetSecurityDescriptorGroup(sd, out, defaulted), TRUE);
            assert_eq!(out.read_unaligned().cast_const(), GROUP_BYTES.as_ptr());
            assert_eq!(defaulted.read_unaligned(), FALSE);
            assert_eq!(SetSecurityDescriptorDacl(sd, TRUE, null(), TRUE), TRUE);
            assert_eq!(GetSecurityDescriptorDacl(sd, present, out, defaulted), TRUE);
            assert_eq!(
                (present.read_unaligned(), defaulted.read_unaligned()),
                (TRUE, TRUE)
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                SetSecurityDescriptorSacl(sd, TRUE, SACL_BYTES.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(GetSecurityDescriptorSacl(sd, present, out, defaulted), TRUE);
            assert_eq!(out.read_unaligned().cast_const(), SACL_BYTES.as_ptr());
            assert_eq!(
                (present.read_unaligned(), defaulted.read_unaligned()),
                (TRUE, FALSE)
            );
            // Turning off an invalid ACL must make even a sizing query ignore it.
            assert_eq!(
                SetSecurityDescriptorDacl(sd, TRUE, 1usize as *const u8, FALSE),
                TRUE
            );
            assert_eq!(IsValidSecurityDescriptor(sd), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_SECURITY_DESCR);
            assert_eq!(SetSecurityDescriptorDacl(sd, FALSE, null(), FALSE), TRUE);
            assert_eq!(GetSecurityDescriptorDacl(sd, present, out, defaulted), TRUE);
            assert_eq!(
                (present.read_unaligned(), defaulted.read_unaligned()),
                (FALSE, FALSE)
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(GetSecurityDescriptorLength(sd), 40 + 12 + 16 + 8);
            let mut relative = [0x55; 57];
            let mut size = 56;
            assert_eq!(
                MakeSelfRelativeSD(sd, relative.as_mut_ptr(), &mut size),
                TRUE
            );
            assert_eq!(&relative[16..20], &[0; 4]);
            assert_eq!(relative[56], 0x55);
            assert_eq!((outputs[0], outputs[17]), (0x55, 0x55));
            assert_eq!(GetSecurityDescriptorOwner(sd, out, null_mut()), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    unsafe fn borrowed(sd: *const u8) -> [*mut u8; 4] {
        let mut fields = [null_mut(); 4];
        let (mut present, mut defaulted) = (0, 0);
        assert_eq!(
            GetSecurityDescriptorOwner(sd, &mut fields[OWNER], &mut defaulted),
            TRUE
        );
        assert_eq!(
            GetSecurityDescriptorGroup(sd, &mut fields[GROUP], &mut defaulted),
            TRUE
        );
        assert_eq!(
            GetSecurityDescriptorSacl(sd, &mut present, &mut fields[SACL], &mut defaulted),
            TRUE
        );
        assert_eq!(
            GetSecurityDescriptorDacl(sd, &mut present, &mut fields[DACL], &mut defaulted),
            TRUE
        );
        fields
    }

    #[test]
    fn conversions_size_all_five_buffers_and_round_trip_unaligned_data() {
        unsafe {
            let mut original = [0u8; 42];
            let sd = original.as_mut_ptr().add(1);
            assert_eq!(InitializeSecurityDescriptor(sd, 1), TRUE);
            assert_eq!(
                SetSecurityDescriptorOwner(sd, OWNER_BYTES.as_ptr(), TRUE),
                TRUE
            );
            assert_eq!(
                SetSecurityDescriptorGroup(sd, GROUP_BYTES.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(
                SetSecurityDescriptorSacl(sd, TRUE, SACL_BYTES.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(
                SetSecurityDescriptorDacl(sd, TRUE, DACL_BYTES.as_ptr(), TRUE),
                TRUE
            );
            assert_eq!(SetSecurityDescriptorControl(sd, 0x1400, 0x1400), TRUE);
            assert_eq!(GetSecurityDescriptorLength(sd), 88);
            let mut packed = [0xda; 74];
            let rel = packed.as_mut_ptr().add(1);
            let mut sizes = [0u8; 22];
            let size = sizes.as_mut_ptr().add(1).cast::<u32>();
            size.write_unaligned(67);
            assert_eq!(MakeSelfRelativeSD(sd, rel, size), FALSE);
            assert_eq!(teb::last_error(), 122);
            assert_eq!(size.read_unaligned(), 68);
            assert_eq!(packed, [0xda; 74]);
            size.write_unaligned(72);
            teb::set_last_error(0x76543210);
            assert_eq!(MakeSelfRelativeSD(sd, rel, size), TRUE);
            assert_eq!(size.read_unaligned(), 72);
            assert_eq!(GetSecurityDescriptorLength(rel), 68);
            assert_eq!(IsValidSecurityDescriptor(rel), TRUE);
            assert_eq!(teb::last_error(), 0x76543210);
            assert_eq!(&packed[69..], &[0xda; 5]);
            assert_eq!(
                borrowed(rel),
                [rel.add(20), rel.add(32), rel.add(48), rel.add(56)]
            );
            let (control, owned) = read_parts(rel).unwrap();
            assert_eq!(control, 0x941d);
            assert_eq!(owned[OWNER], OWNER_BYTES);
            assert_eq!(owned[GROUP], GROUP_BYTES);
            assert_eq!(owned[SACL], SACL_BYTES);
            assert_eq!(owned[DACL], DACL_BYTES);
            assert_eq!(SetSecurityDescriptorOwner(rel, null(), FALSE), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_SECURITY_DESCR);
            assert_eq!(SetSecurityDescriptorSacl(rel, FALSE, null(), FALSE), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_SECURITY_DESCR);
            assert_eq!(MakeSelfRelativeSD(rel, null_mut(), size), FALSE);
            assert_eq!(teb::last_error(), 1361);
            assert_eq!(size.read_unaligned(), 72);

            let mut output = [0xab; 90];
            let abs = output.as_mut_ptr().add(1);
            let dacl = abs.add(40);
            let sacl = abs.add(52);
            let owner = abs.add(60);
            let group = abs.add(72);
            let d = size.add(1);
            let s = size.add(2);
            let o = size.add(3);
            let g = size.add(4);
            size.write_unaligned(0);
            assert_eq!(
                MakeAbsoluteSD(rel, abs, size, dacl, d, sacl, s, owner, o, group, g),
                FALSE
            );
            assert_eq!(teb::last_error(), 122);
            assert_eq!(
                [size, d, s, o, g].map(|p| p.read_unaligned()),
                [40, 12, 8, 12, 16]
            );
            assert_eq!(
                MakeAbsoluteSD(rel, abs, size, dacl, d, sacl, s, owner, o, null_mut(), g),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(output, [0xab; 90]);
            assert_eq!(
                MakeAbsoluteSD(rel, abs, size, dacl, d, sacl, s, owner, o, group, g),
                TRUE
            );
            assert_eq!(
                read_parts(abs).unwrap(),
                (control & !SE_SELF_RELATIVE, owned)
            );
            assert_eq!(borrowed(abs), [owner, group, sacl, dacl]);
            assert_eq!(&output[41..53], &DACL_BYTES);
            assert_eq!(&output[53..61], &SACL_BYTES);
            assert_eq!(&output[61..73], &OWNER_BYTES);
            assert_eq!(&output[73..89], &GROUP_BYTES);
            assert_eq!((output[0], output[89]), (0xab, 0xab));
            assert_eq!((sizes[0], sizes[21]), (0, 0));
        }
    }

    #[test]
    fn invalid_headers_offsets_component_lengths_and_ace_counts_fail_closed() {
        unsafe {
            assert_eq!(IsValidSecurityDescriptor(null()), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_SECURITY_DESCR);
            assert_eq!(IsValidSecurityDescriptor(1usize as *const u8), FALSE);
            assert_eq!(GetSecurityDescriptorLength(null()), 0);
            let mut packed = [0; 33];
            let rel = packed.as_mut_ptr().add(1);
            rel.write(1);
            rel.add(2).cast::<u16>().write_unaligned(SE_SELF_RELATIVE);
            rel.add(4).cast::<u32>().write_unaligned(4);
            assert_eq!(IsValidSecurityDescriptor(rel), FALSE);
            rel.add(4).cast::<u32>().write_unaligned(20);
            packed[21..].copy_from_slice(&OWNER_BYTES);
            assert_eq!(valid_relative(rel, 32, 1), 1);
            assert_eq!(valid_relative(rel, 32, 2), 0);
            assert_eq!(valid_relative(rel, 31, 1), 0);
            assert_eq!(valid_relative(rel, 19, 0), 0);
            rel.add(21).write(16);
            assert_eq!(IsValidSecurityDescriptor(rel), FALSE);
            rel.add(4).cast::<u32>().write_unaligned(0);
            rel.add(2)
                .cast::<u16>()
                .write_unaligned(SE_SELF_RELATIVE | SE_DACL_PRESENT);
            rel.add(16).cast::<u32>().write_unaligned(20);
            packed[21..].copy_from_slice(&DACL_BYTES);
            assert_eq!(valid_relative(rel, 32, 0), 1);
            rel.add(24).cast::<u16>().write_unaligned(2);
            assert_eq!(IsValidSecurityDescriptor(rel), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_SECURITY_DESCR);
        }
    }
    #[test]
    fn private_descriptor_queries_filter_components_and_report_short_buffers() {
        unsafe {
            let mut absolute = [0u8; 42];
            let sd = absolute.as_mut_ptr().add(1);
            assert_eq!(InitializeSecurityDescriptor(sd, 1), TRUE);
            assert_eq!(
                SetSecurityDescriptorOwner(sd, OWNER_BYTES.as_ptr(), TRUE),
                TRUE
            );
            assert_eq!(
                SetSecurityDescriptorGroup(sd, GROUP_BYTES.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(
                SetSecurityDescriptorDacl(sd, TRUE, DACL_BYTES.as_ptr(), TRUE),
                TRUE
            );
            assert_eq!(SetSecurityDescriptorSacl(sd, TRUE, null(), FALSE), TRUE);
            assert_eq!(SetSecurityDescriptorControl(sd, 0x1000, 0x1000), TRUE);
            let mut input = [0u8; 62];
            let relative = input.as_mut_ptr().add(1);
            assert_eq!(MakeSelfRelativeSD(sd, relative, &mut 60), TRUE);
            let mut raw = [0xe3u8; 62];
            let result = raw.as_mut_ptr().add(1);
            let mut sizes = [0x55u8; 6];
            let needed = sizes.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                GetPrivateObjectSecurity(relative, 6, result, 47, needed),
                FALSE
            );
            assert_eq!(teb::last_error(), 122);
            assert_eq!(needed.read_unaligned(), 48);
            assert_eq!(raw, [0xe3; 62]);
            assert_eq!(
                GetPrivateObjectSecurity(relative, 6, result, 48, needed),
                TRUE
            );
            assert_eq!(
                read_parts(result).unwrap().0,
                SE_SELF_RELATIVE | SE_DACL_PRESENT | SE_DACL_DEFAULTED
            );
            assert_eq!(
                borrowed(result),
                [null_mut(), result.add(20), null_mut(), result.add(36)]
            );
            assert_eq!(&raw[21..37], &GROUP_BYTES);
            assert_eq!(&raw[37..49], &DACL_BYTES);
            assert!(raw[49..].iter().all(|&b| b == 0xe3));
            assert_eq!(
                GetPrivateObjectSecurity(relative, 8, result, 20, needed),
                TRUE
            );
            assert_eq!(
                read_parts(result).unwrap().0,
                SE_SELF_RELATIVE | SE_SACL_PRESENT
            );
            assert_eq!(borrowed(result), [null_mut(); 4]);
            assert_eq!(GetPrivateObjectSecurity(sd, 15, result, 60, needed), TRUE);
            assert_eq!(GetSecurityDescriptorLength(result), 60);
            assert_eq!(read_parts(result).unwrap().0, 0x801d);
            assert_eq!((sizes[0], sizes[5]), (0x55, 0x55));
            assert_eq!(
                GetPrivateObjectSecurity(sd, 1, result, 60, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                GetPrivateObjectSecurity(sd, 0x10, result, 60, needed),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
        }
    }
    #[test]
    fn conversion_preserves_all_acl_capacity_bytes_without_rounding_up() {
        unsafe {
            let mut absolute = [0u8; 40];
            let sd = absolute.as_mut_ptr();
            let sacl = [2u8, 0, 9, 0, 0, 0, 0, 0, 0xaa];
            let dacl = [2u8, 0, 11, 0, 0, 0, 0, 0, 0xbb, 0xcc, 0xdd];
            assert_eq!(InitializeSecurityDescriptor(sd, 1), TRUE);
            assert_eq!(
                SetSecurityDescriptorSacl(sd, TRUE, sacl.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(
                SetSecurityDescriptorDacl(sd, TRUE, dacl.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(GetSecurityDescriptorLength(sd), 60);
            let mut packed = [0x55u8; 42];
            let rel = packed.as_mut_ptr().add(1);
            let mut size = 0;
            assert_eq!(MakeSelfRelativeSD(sd, null_mut(), &mut size), FALSE);
            assert_eq!(teb::last_error(), 122);
            assert_eq!(size, 40);
            assert_eq!(MakeSelfRelativeSD(sd, rel, &mut size), TRUE);
            assert_eq!(GetSecurityDescriptorLength(rel), 40);
            assert_eq!(&packed[21..30], &sacl);
            assert_eq!(&packed[30..41], &dacl);
            assert_eq!((packed[0], packed[41]), (0x55, 0x55));
            let (mut present, mut defaulted, mut acl) = (0, 0, null_mut());
            assert_eq!(
                GetSecurityDescriptorDacl(rel, &mut present, &mut acl, &mut defaulted),
                TRUE
            );
            assert_eq!((present, acl, defaulted), (TRUE, rel.add(29), FALSE));
        }
    }
    #[test]
    fn inaccessible_and_sparse_inputs_do_not_publish_partial_copies() {
        unsafe {
            let mut absolute = [0u8; 40];
            let sd = absolute.as_mut_ptr();
            assert_eq!(InitializeSecurityDescriptor(sd, 1), TRUE);
            assert_eq!(
                SetSecurityDescriptorOwner(sd, OWNER_BYTES.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(
                SetSecurityDescriptorGroup(sd, 1usize as *const u8, FALSE),
                TRUE
            );
            let mut out = [0x44u8; 34];
            let dest = out.as_mut_ptr().add(1);
            let mut size = 0;
            assert_eq!(GetPrivateObjectSecurity(sd, 2, dest, 32, &mut size), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_SECURITY_DESCR);
            assert_eq!(out, [0x44; 34]);
            // Only the selected SID should be inspected.
            assert_eq!(GetPrivateObjectSecurity(sd, 1, dest, 32, &mut size), TRUE);
            assert_eq!(size, 32);
            assert_eq!(&out[21..33], &OWNER_BYTES);

            // The original has a gap after the header. A direct copy cannot
            // preserve its source offset within the advertised destination.
            let mut sparse = [0u8; 44];
            sparse[0] = 1;
            sparse[2..4].copy_from_slice(&SE_SELF_RELATIVE.to_le_bytes());
            sparse[4..8].copy_from_slice(&32u32.to_le_bytes());
            sparse[32..].copy_from_slice(&OWNER_BYTES);
            assert_eq!(valid_relative(sparse.as_ptr(), 44, 1), 1);
            assert_eq!(GetSecurityDescriptorLength(sparse.as_ptr()), 32);
            out.fill(0x44);
            assert_eq!(
                copy_descriptor(sparse.as_ptr(), dest),
                STATUS_INVALID_SECURITY_DESCR
            );
            assert_eq!(out, [0x44; 34]);
            // Rebuilding a selected subset packs the SID back against its header.
            assert_eq!(
                GetPrivateObjectSecurity(sparse.as_ptr(), 1, dest, 32, &mut size),
                TRUE
            );
            assert_eq!(&out[21..33], &OWNER_BYTES);
            assert_eq!((out[0], out[33]), (0x44, 0x44));
        }
    }
}
