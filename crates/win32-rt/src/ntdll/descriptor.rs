//! NT operations on guest security descriptor buffers. Shared with the
//! Win32 entry points, retaining NTSTATUS and single-byte BOOLEAN fields.
//!
//! Adapted from Wine 12.0-rc2 dlls/ntdll/sec.c and include/winternl.h.
//! Copyright 1996-1998 Marcus Meissner, 2003 CodeWeavers Inc. (Ulrich Czekalla).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32::{descriptor as sd, private_object as private};
use crate::types::{HANDLE, NTSTATUS};

pub unsafe extern "win64" fn RtlCreateSecurityDescriptor(
    descriptor: *mut u8,
    revision: u32,
) -> NTSTATUS {
    sd::create(descriptor, revision)
}

pub unsafe extern "win64" fn RtlCopySecurityDescriptor(
    source: *const u8,
    destination: *mut u8,
) -> NTSTATUS {
    sd::copy_descriptor(source, destination)
}

pub unsafe extern "win64" fn RtlValidSecurityDescriptor(descriptor: *const u8) -> u8 {
    sd::valid(descriptor)
}

pub unsafe extern "win64" fn RtlValidRelativeSecurityDescriptor(
    descriptor: *const u8,
    length: u32,
    required: u32,
) -> u8 {
    sd::valid_relative(descriptor, length, required)
}

pub unsafe extern "win64" fn RtlLengthSecurityDescriptor(descriptor: *const u8) -> u32 {
    sd::length(descriptor)
}

pub unsafe extern "win64" fn RtlGetControlSecurityDescriptor(
    descriptor: *const u8,
    control: *mut u16,
    revision: *mut u32,
) -> NTSTATUS {
    sd::get_control(descriptor, control, revision)
}

pub unsafe extern "win64" fn RtlSetControlSecurityDescriptor(
    descriptor: *mut u8,
    mask: u16,
    bits: u16,
) -> NTSTATUS {
    sd::set_control(descriptor, mask, bits)
}

pub unsafe extern "win64" fn RtlGetOwnerSecurityDescriptor(
    descriptor: *const u8,
    owner: *mut *mut u8,
    defaulted: *mut u8,
) -> NTSTATUS {
    sd::get_sid(descriptor, owner, defaulted, false)
}

pub unsafe extern "win64" fn RtlSetOwnerSecurityDescriptor(
    descriptor: *mut u8,
    owner: *const u8,
    defaulted: u8,
) -> NTSTATUS {
    sd::set_sid(descriptor, owner, defaulted, false)
}

pub unsafe extern "win64" fn RtlGetGroupSecurityDescriptor(
    descriptor: *const u8,
    group: *mut *mut u8,
    defaulted: *mut u8,
) -> NTSTATUS {
    sd::get_sid(descriptor, group, defaulted, true)
}

pub unsafe extern "win64" fn RtlSetGroupSecurityDescriptor(
    descriptor: *mut u8,
    group: *const u8,
    defaulted: u8,
) -> NTSTATUS {
    sd::set_sid(descriptor, group, defaulted, true)
}

pub unsafe extern "win64" fn RtlGetDaclSecurityDescriptor(
    descriptor: *const u8,
    present: *mut u8,
    acl: *mut *mut u8,
    defaulted: *mut u8,
) -> NTSTATUS {
    sd::get_acl(descriptor, present, acl, defaulted, false)
}

pub unsafe extern "win64" fn RtlSetDaclSecurityDescriptor(
    descriptor: *mut u8,
    present: u8,
    acl: *const u8,
    defaulted: u8,
) -> NTSTATUS {
    sd::set_acl(descriptor, present, acl, defaulted, false)
}

pub unsafe extern "win64" fn RtlGetSaclSecurityDescriptor(
    descriptor: *const u8,
    present: *mut u8,
    acl: *mut *mut u8,
    defaulted: *mut u8,
) -> NTSTATUS {
    sd::get_acl(descriptor, present, acl, defaulted, true)
}

pub unsafe extern "win64" fn RtlSetSaclSecurityDescriptor(
    descriptor: *mut u8,
    present: u8,
    acl: *const u8,
    defaulted: u8,
) -> NTSTATUS {
    sd::set_acl(descriptor, present, acl, defaulted, true)
}

pub unsafe extern "win64" fn RtlMakeSelfRelativeSD(
    source: *const u8,
    destination: *mut u8,
    size: *mut u32,
) -> NTSTATUS {
    sd::make_relative(source, destination, size, false)
}

pub unsafe extern "win64" fn RtlAbsoluteToSelfRelativeSD(
    source: *const u8,
    destination: *mut u8,
    size: *mut u32,
) -> NTSTATUS {
    sd::make_relative(source, destination, size, true)
}

// Every argument in this eleven-slot call is pointer-sized on both Win64
// and Darwin. Preserve DACL, SACL, owner, group order across the stack split.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn RtlSelfRelativeToAbsoluteSD(
    relative: *const u8,
    absolute: *mut u8,
    absolute_size: *mut u32,
    dacl: *mut u8,
    dacl_size: *mut u32,
    sacl: *mut u8,
    sacl_size: *mut u32,
    owner: *mut u8,
    owner_size: *mut u32,
    group: *mut u8,
    group_size: *mut u32,
) -> NTSTATUS {
    sd::make_absolute(
        relative,
        absolute,
        absolute_size,
        dacl,
        dacl_size,
        sacl,
        sacl_size,
        owner,
        owner_size,
        group,
        group_size,
    )
}

// Private objects are self-relative guest process-heap buffers. These
// operations share the Win32 descriptor builder and read-only guest token
// defaults. They do not install security settings on files or OS objects.
// Native signatures and ownership follow phnt ntrtl.h and ntapi ntrtl.rs,
// including the byte BOOLEAN in RtlConvertToAutoInheritSecurityObject.
fn private_status(result: Result<(), u32>) -> NTSTATUS {
    match result {
        Ok(()) => super::STATUS_SUCCESS,
        Err(code) => super::user_security::ntstatus(code),
    }
}

pub unsafe extern "win64" fn RtlNewSecurityObject(
    parent: *const u8,
    creator: *const u8,
    out: *mut *mut u8,
    container: u8,
    token: HANDLE,
    mapping: *const u8,
) -> NTSTATUS {
    RtlNewSecurityObjectEx(
        parent,
        creator,
        out,
        std::ptr::null(),
        container,
        0,
        token,
        mapping,
    )
}

// RtlNewInstanceSecurityObject is a Wine spec stub. The PHNT signature
// and the public ReactOS RTL behavior agree on the reuse condition: only
// unchanged inputs with the same token ModifiedId need no new descriptor.
pub unsafe extern "win64" fn RtlNewInstanceSecurityObject(
    parent_changed: u8,
    creator_changed: u8,
    old_modified_id: *const u64,
    new_modified_id: *mut u64,
    parent: *const u8,
    creator: *const u8,
    out: *mut *mut u8,
    container: u8,
    token: HANDLE,
    mapping: *const u8,
) -> NTSTATUS {
    use crate::kernel32::memory::inaccessible;

    if old_modified_id.is_null() || new_modified_id.is_null() || out.is_null() {
        return super::STATUS_INVALID_PARAMETER;
    }
    let mut old = [0u8; 8];
    if inaccessible(old_modified_id as usize, 8, false).is_some()
        || !crate::crash::safe_read(old_modified_id as u64, &mut old)
        || inaccessible(new_modified_id as usize, 8, true).is_some()
        || inaccessible(out as usize, 8, true).is_some()
    {
        return super::STATUS_ACCESS_VIOLATION;
    }
    let current = match crate::advapi32::token_modified_id(token) {
        Ok(id) => id,
        Err(code) => return super::user_security::ntstatus(code),
    };
    new_modified_id.write_unaligned(current);
    if parent_changed == 0 && creator_changed == 0 && current == u64::from_le_bytes(old) {
        out.write_unaligned(std::ptr::null_mut());
        return super::STATUS_SUCCESS;
    }
    RtlNewSecurityObject(parent, creator, out, container, token, mapping)
}

pub unsafe extern "win64" fn RtlNewSecurityObjectEx(
    parent: *const u8,
    creator: *const u8,
    out: *mut *mut u8,
    object_type: *const u8,
    container: u8,
    flags: u32,
    token: HANDLE,
    mapping: *const u8,
) -> NTSTATUS {
    private_status(private::create(
        parent,
        creator,
        out,
        private::Types::One(object_type),
        container.into(),
        flags,
        token,
        mapping,
    ))
}

pub unsafe extern "win64" fn RtlNewSecurityObjectWithMultipleInheritance(
    parent: *const u8,
    creator: *const u8,
    out: *mut *mut u8,
    object_types: *const *const u8,
    count: u32,
    container: u8,
    flags: u32,
    token: HANDLE,
    mapping: *const u8,
) -> NTSTATUS {
    private_status(private::create(
        parent,
        creator,
        out,
        private::Types::Many(object_types, count),
        container.into(),
        flags,
        token,
        mapping,
    ))
}

pub unsafe extern "win64" fn RtlConvertToAutoInheritSecurityObject(
    parent: *const u8,
    current: *const u8,
    out: *mut *mut u8,
    object_type: *const u8,
    container: u8,
    mapping: *const u8,
) -> NTSTATUS {
    private_status(private::convert_private(
        parent,
        current,
        out,
        object_type,
        container,
        mapping,
    ))
}

pub unsafe extern "win64" fn RtlQuerySecurityObject(
    object: *const u8,
    information: u32,
    destination: *mut u8,
    capacity: u32,
    required: *mut u32,
) -> NTSTATUS {
    sd::query_private(object, information, destination, capacity, required, true)
}

pub unsafe extern "win64" fn RtlSetSecurityObject(
    information: u32,
    modification: *const u8,
    object: *mut *mut u8,
    mapping: *const u8,
    token: HANDLE,
) -> NTSTATUS {
    private_status(private::modify(
        information,
        modification,
        object,
        0,
        mapping,
        token,
    ))
}

pub unsafe extern "win64" fn RtlDeleteSecurityObject(object: *mut *mut u8) -> NTSTATUS {
    // NT releases the descriptor and leaves the caller's slot unchanged.
    private_status(private::destroy(object, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ntdll::{
        STATUS_BAD_DESCRIPTOR_FORMAT, STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_PARAMETER,
        STATUS_INVALID_SECURITY_DESCR, STATUS_SUCCESS, STATUS_UNKNOWN_REVISION,
    };
    use std::ptr::{null, null_mut};

    static OWNER: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 42, 0, 0, 0];
    static GROUP: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 12, 0, 0, 0, 34, 0, 0, 0];
    static DACL: [u8; 8] = [2, 0, 8, 0, 0, 0, 0, 0];
    // Empty, with 12 bytes of free space to distinguish the SACL size slot.
    static SACL: [u8; 20] = [
        2, 0, 20, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12,
    ];

    unsafe fn populate(sd: *mut u8) {
        assert_eq!(RtlCreateSecurityDescriptor(sd, 1), STATUS_SUCCESS);
        assert_eq!(
            RtlSetOwnerSecurityDescriptor(sd, OWNER.as_ptr(), 2),
            STATUS_SUCCESS
        );
        assert_eq!(
            RtlSetGroupSecurityDescriptor(sd, GROUP.as_ptr(), 0),
            STATUS_SUCCESS
        );
        assert_eq!(
            RtlSetSaclSecurityDescriptor(sd, 1, SACL.as_ptr(), 0),
            STATUS_SUCCESS
        );
        assert_eq!(
            RtlSetDaclSecurityDescriptor(sd, 1, DACL.as_ptr(), 1),
            STATUS_SUCCESS
        );
    }

    #[test]
    fn descriptor_exports_use_nt_signatures() {
        macro_rules! check {
            ($name:ident($($arg:ty),* $(,)?) -> $result:ty) => {{
                let function: unsafe extern "win64" fn($($arg),*) -> $result = $name;
                let name = stringify!($name);
                let direct = crate::ntdll::EXPORTS.iter().find(|e| e.name == name).unwrap();
                assert_eq!(direct.ptr.0, function as *const (), "{name}");
                assert_eq!(crate::lookup("ntdll.dll", name), Some(function as *const ()), "{name}");
            }};
        }
        type In = *const u8;
        type Out = *mut u8;
        type Size = *mut u32;
        check!(
            RtlNewInstanceSecurityObject(
                u8,
                u8,
                *const u64,
                *mut u64,
                In,
                In,
                *mut Out,
                u8,
                HANDLE,
                In,
            ) -> NTSTATUS
        );
        check!(RtlNewSecurityObject(In, In, *mut Out, u8, HANDLE, In) -> NTSTATUS);
        check!(RtlNewSecurityObjectEx(In, In, *mut Out, In, u8, u32, HANDLE, In) -> NTSTATUS);
        check!(
            RtlNewSecurityObjectWithMultipleInheritance(
                In,
                In,
                *mut Out,
                *const In,
                u32,
                u8,
                u32,
                HANDLE,
                In,
            ) -> NTSTATUS
        );
        check!(RtlConvertToAutoInheritSecurityObject(In, In, *mut Out, In, u8, In) -> NTSTATUS);
        check!(RtlQuerySecurityObject(In, u32, Out, u32, Size) -> NTSTATUS);
        check!(RtlSetSecurityObject(u32, In, *mut Out, In, HANDLE) -> NTSTATUS);
        check!(RtlDeleteSecurityObject(*mut Out) -> NTSTATUS);
        assert_eq!(
            crate::lookup("netapi32.dll", "NetpDeleteSecurityObject"),
            Some(RtlDeleteSecurityObject as *const ()),
        );
        check!(RtlCreateSecurityDescriptor(Out, u32) -> NTSTATUS);
        check!(RtlCopySecurityDescriptor(In, Out) -> NTSTATUS);
        check!(RtlValidSecurityDescriptor(In) -> u8);
        check!(RtlValidRelativeSecurityDescriptor(In, u32, u32) -> u8);
        check!(RtlLengthSecurityDescriptor(In) -> u32);
        check!(RtlGetControlSecurityDescriptor(In, *mut u16, Size) -> NTSTATUS);
        check!(RtlSetControlSecurityDescriptor(Out, u16, u16) -> NTSTATUS);
        check!(RtlGetOwnerSecurityDescriptor(In, *mut Out, Out) -> NTSTATUS);
        check!(RtlSetOwnerSecurityDescriptor(Out, In, u8) -> NTSTATUS);
        check!(RtlGetGroupSecurityDescriptor(In, *mut Out, Out) -> NTSTATUS);
        check!(RtlSetGroupSecurityDescriptor(Out, In, u8) -> NTSTATUS);
        check!(RtlGetDaclSecurityDescriptor(In, Out, *mut Out, Out) -> NTSTATUS);
        check!(RtlSetDaclSecurityDescriptor(Out, u8, In, u8) -> NTSTATUS);
        check!(RtlGetSaclSecurityDescriptor(In, Out, *mut Out, Out) -> NTSTATUS);
        check!(RtlSetSaclSecurityDescriptor(Out, u8, In, u8) -> NTSTATUS);
        check!(RtlMakeSelfRelativeSD(In, Out, Size) -> NTSTATUS);
        check!(RtlAbsoluteToSelfRelativeSD(In, Out, Size) -> NTSTATUS);
        check!(RtlSelfRelativeToAbsoluteSD(In, Out, Size, Out, Size, Out, Size, Out, Size, Out, Size) -> NTSTATUS);
    }

    #[test]
    fn creation_and_control_preserve_canaries_and_report_invalid_revision() {
        let mut bytes = [0xa5u8; 42];
        let mut fields = [0xbcu8; 10];
        unsafe {
            let sd = bytes.as_mut_ptr().add(1);
            let control = fields.as_mut_ptr().add(1).cast::<u16>();
            let revision = fields.as_mut_ptr().add(5).cast::<u32>();
            assert_eq!(RtlValidSecurityDescriptor(null()), 0);
            assert_eq!(RtlLengthSecurityDescriptor(null()), 0);
            assert_eq!(RtlCreateSecurityDescriptor(sd, 2), STATUS_UNKNOWN_REVISION);
            assert_eq!(bytes, [0xa5; 42]);
            assert_eq!(
                RtlGetControlSecurityDescriptor(sd, control, revision),
                STATUS_UNKNOWN_REVISION
            );
            assert_eq!(revision.read_unaligned(), 0xa5);
            assert_eq!(control.read_unaligned(), 0xbcbc);
            assert_eq!(RtlCreateSecurityDescriptor(sd, 1), STATUS_SUCCESS);
            assert_eq!((bytes[0], bytes[1], bytes[41]), (0xa5, 1, 0xa5));
            assert_eq!(&bytes[2..41], &[0; 39]);
            assert_eq!(RtlValidSecurityDescriptor(sd), 1);
            assert_eq!(RtlLengthSecurityDescriptor(sd), 40);
            assert_eq!(
                RtlSetControlSecurityDescriptor(sd, 0x1000, 0x3000),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlSetControlSecurityDescriptor(sd, 0x8000, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlSetControlSecurityDescriptor(sd, 0, 4),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlGetControlSecurityDescriptor(sd, control, revision),
                STATUS_SUCCESS
            );
            assert_eq!(fields, [0xbc, 0, 0x10, 0xbc, 0xbc, 1, 0, 0, 0, 0xbc]);
        }
    }

    #[test]
    fn absent_and_present_null_acls_have_distinct_boolean_outputs() {
        let mut bytes = [0u8; 40];
        let mut flags = [0x55u8; 5];
        let mut output = [0x7cu8; 10];
        unsafe {
            let sd = bytes.as_mut_ptr();
            let present = flags.as_mut_ptr().add(1);
            let defaulted = flags.as_mut_ptr().add(3);
            let acl = output.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(RtlCreateSecurityDescriptor(sd, 1), STATUS_SUCCESS);
            assert_eq!(
                RtlGetSaclSecurityDescriptor(sd, present, acl, defaulted),
                STATUS_SUCCESS
            );
            assert_eq!(flags, [0x55, 0, 0x55, 0x55, 0x55]);
            assert_eq!(output, [0x7c; 10]);
            assert_eq!(
                RtlGetDaclSecurityDescriptor(sd, present, acl, defaulted),
                STATUS_SUCCESS
            );
            assert_eq!(flags, [0x55, 0, 0x55, 0, 0x55]);
            assert!(acl.read_unaligned().is_null());
            assert_eq!(
                RtlSetDaclSecurityDescriptor(sd, 0xff, null(), 2),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlGetDaclSecurityDescriptor(sd, present, acl, defaulted),
                STATUS_SUCCESS
            );
            assert_eq!(flags, [0x55, 1, 0x55, 1, 0x55]);
            assert!(acl.read_unaligned().is_null());
            assert_eq!((output[0], output[9]), (0x7c, 0x7c));
            assert_eq!(
                RtlGetGroupSecurityDescriptor(sd, null_mut(), defaulted),
                STATUS_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn relative_conversion_checks_byte_length_fields_and_required_sids() {
        let mut raw = [0u8; 42];
        let mut relative = [0xeau8; 82];
        let mut copy = [0u8; 76];
        let mut length = [0u8; 6];
        unsafe {
            let absolute = raw.as_mut_ptr().add(1);
            let rel = relative.as_mut_ptr().add(1);
            let size = length.as_mut_ptr().add(1).cast::<u32>();
            populate(absolute);
            assert_eq!(RtlLengthSecurityDescriptor(absolute), 96);
            assert_eq!(RtlValidRelativeSecurityDescriptor(absolute, 40, 0), 0);
            assert_eq!(
                RtlMakeSelfRelativeSD(absolute, null_mut(), size),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(size.read_unaligned(), 76);
            size.write_unaligned(80);
            assert_eq!(
                RtlAbsoluteToSelfRelativeSD(absolute, rel, size),
                STATUS_SUCCESS
            );
            assert_eq!(size.read_unaligned(), 80);
            assert_eq!(relative[0], 0xea);
            assert_eq!(&relative[77..], &[0xea; 5]);
            assert_eq!(RtlLengthSecurityDescriptor(rel), 76);
            assert_eq!(
                rel.add(4).cast::<[u32; 4]>().read_unaligned(),
                [20, 32, 48, 68]
            );
            assert_eq!(RtlValidRelativeSecurityDescriptor(rel, 76, 3), 1);
            assert_eq!(RtlValidRelativeSecurityDescriptor(rel, 75, 0), 0);
            assert_eq!(RtlValidRelativeSecurityDescriptor(rel, 19, 0), 0);
            let mut value = null_mut();
            let mut defaulted = 0;
            let mut present = 0;
            assert_eq!(
                RtlGetOwnerSecurityDescriptor(rel, &mut value, &mut defaulted),
                STATUS_SUCCESS
            );
            assert_eq!((value, defaulted), (rel.add(20), 1));
            assert_eq!(
                RtlGetGroupSecurityDescriptor(rel, &mut value, &mut defaulted),
                STATUS_SUCCESS
            );
            assert_eq!((value, defaulted), (rel.add(32), 0));
            assert_eq!(
                RtlGetSaclSecurityDescriptor(rel, &mut present, &mut value, &mut defaulted),
                STATUS_SUCCESS
            );
            assert_eq!((value, present, defaulted), (rel.add(48), 1, 0));
            assert_eq!(
                RtlGetDaclSecurityDescriptor(rel, &mut present, &mut value, &mut defaulted),
                STATUS_SUCCESS
            );
            assert_eq!((value, present, defaulted), (rel.add(68), 1, 1));
            assert_eq!(
                RtlSetOwnerSecurityDescriptor(rel, null(), 0),
                STATUS_INVALID_SECURITY_DESCR
            );
            assert_eq!(
                RtlSetSaclSecurityDescriptor(rel, 0, null(), 0),
                STATUS_INVALID_SECURITY_DESCR
            );
            size.write_unaligned(76);
            assert_eq!(
                RtlAbsoluteToSelfRelativeSD(rel, copy.as_mut_ptr(), size),
                STATUS_BAD_DESCRIPTOR_FORMAT
            );
            assert_eq!(
                RtlMakeSelfRelativeSD(rel, copy.as_mut_ptr(), size),
                STATUS_SUCCESS
            );
            assert_eq!(copy, relative[1..77]);
            copy.fill(0);
            assert_eq!(
                RtlCopySecurityDescriptor(rel, copy.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(copy, relative[1..77]);
            rel.add(4).cast::<u32>().write_unaligned(0);
            assert_eq!(RtlValidRelativeSecurityDescriptor(rel, 76, 2), 1);
            assert_eq!(RtlValidRelativeSecurityDescriptor(rel, 76, 1), 0);
            for bad_offset in [4, 21, 76, u32::MAX - 3] {
                rel.add(4).cast::<u32>().write_unaligned(bad_offset);
                assert_eq!(RtlValidRelativeSecurityDescriptor(rel, 76, 0), 0);
            }
        }
    }

    #[test]
    fn absolute_conversion_reports_all_sizes_before_copying_any_payload() {
        let mut raw = [0u8; 40];
        let mut relative = [0u8; 76];
        let mut out = [0xa7u8; 102];
        let mut lengths = [0u8; 22];
        unsafe {
            populate(raw.as_mut_ptr());
            let rel = relative.as_mut_ptr();
            assert_eq!(
                RtlMakeSelfRelativeSD(raw.as_ptr(), rel, &mut 76),
                STATUS_SUCCESS
            );
            let sizes = lengths.as_mut_ptr().add(1).cast::<u32>();
            let convert = |sd: *mut u8, dacl, sacl, owner, group| {
                RtlSelfRelativeToAbsoluteSD(
                    rel,
                    sd,
                    sizes,
                    dacl,
                    sizes.add(1),
                    sacl,
                    sizes.add(2),
                    owner,
                    sizes.add(3),
                    group,
                    sizes.add(4),
                )
            };
            assert_eq!(
                convert(null_mut(), null_mut(), null_mut(), null_mut(), null_mut()),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(
                sizes.cast::<[u32; 5]>().read_unaligned(),
                [40, 8, 20, 12, 16]
            );
            let sd = out.as_mut_ptr().add(1);
            let (dacl, sacl, owner, group) = (sd.add(40), sd.add(48), sd.add(68), sd.add(80));
            sizes.add(3).write_unaligned(11);
            sizes.add(4).write_unaligned(20);
            assert_eq!(
                convert(sd, dacl, sacl, owner, group),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(
                sizes.cast::<[u32; 5]>().read_unaligned(),
                [40, 8, 20, 12, 20]
            );
            assert_eq!(out, [0xa7; 102]);
            assert_eq!(convert(sd, dacl, sacl, owner, group), STATUS_SUCCESS);
            assert_eq!(
                sd.add(8).cast::<[*mut u8; 4]>().read_unaligned(),
                [owner, group, sacl, dacl]
            );
            assert_eq!(&out[41..49], &DACL);
            assert_eq!(&out[49..69], &SACL);
            assert_eq!(&out[69..81], &OWNER);
            assert_eq!(&out[81..97], &GROUP);
            assert_eq!(out[0], 0xa7);
            assert_eq!(&out[97..], &[0xa7; 5]);
            assert_eq!(RtlLengthSecurityDescriptor(sd), 96);
        }
    }

    #[test]
    fn absolute_copy_owns_distinct_heap_allocations() {
        let mut raw = [0u8; 40];
        let mut copy = [0u8; 42];
        unsafe {
            populate(raw.as_mut_ptr());
            let dest = copy.as_mut_ptr().add(1);
            assert_eq!(
                RtlCopySecurityDescriptor(raw.as_ptr(), dest),
                STATUS_SUCCESS
            );
            let components = dest.add(8).cast::<[*mut u8; 4]>().read_unaligned();
            let expected: [&[u8]; 4] = [&OWNER, &GROUP, &SACL, &DACL];
            for (p, data) in components.into_iter().zip(expected) {
                assert!(!p.is_null());
                assert_ne!(p.cast_const(), data.as_ptr());
                assert_eq!(crate::heap::size(p.cast()), Some(data.len()));
                assert_eq!(std::slice::from_raw_parts(p, data.len()), data);
                assert!(crate::heap::free(p.cast()));
            }
        }
    }

    const PROCESS_TOKEN: HANDLE = -4isize as HANDLE;
    const MAPPING: [u32; 4] = [0x100, 0x200, 0x400, 0x700];

    #[test]
    fn private_query_sizes_every_selection_without_touching_excess_storage() {
        unsafe {
            let mut absolute = [0xa5u8; 42];
            let sd = absolute.as_mut_ptr().add(1);
            populate(sd);
            let mut relative = [0x76u8; 78];
            let source = relative.as_mut_ptr().add(1);
            let mut total = 76;
            assert_eq!(
                RtlMakeSelfRelativeSD(sd, source, &mut total),
                STATUS_SUCCESS
            );
            let before = relative;

            let mut size = [0x4fu8; 6];
            let required = size.as_mut_ptr().add(1).cast::<u32>();
            for info in 0..=15 {
                let mut expected = vec![0u8; 20];
                expected[0] = 1;
                let mut control = 0x8000u16;
                for (mask, slot, bits, data) in [
                    (1, 4, 1, &OWNER[..]),
                    (2, 8, 0, &GROUP[..]),
                    (8, 12, 0x10, &SACL[..]),
                    (4, 16, 0x0c, &DACL[..]),
                ] {
                    if info & mask != 0 {
                        let offset = expected.len() as u32;
                        expected[slot..slot + 4].copy_from_slice(&offset.to_le_bytes());
                        expected.extend_from_slice(data);
                        control |= bits;
                    }
                }
                expected[2..4].copy_from_slice(&control.to_le_bytes());
                let need = expected.len() as u32;
                assert_eq!(
                    RtlQuerySecurityObject(source, info, null_mut(), u32::MAX, required),
                    STATUS_BUFFER_TOO_SMALL
                );
                assert_eq!(required.read_unaligned(), need);
                let mut buffer = [0x8bu8; 86];
                let dest = buffer.as_mut_ptr().add(1);
                assert_eq!(
                    RtlQuerySecurityObject(source, info, dest, need - 1, required),
                    STATUS_BUFFER_TOO_SMALL
                );
                assert_eq!(required.read_unaligned(), need);
                assert_eq!(buffer, [0x8b; 86]);
                assert_eq!(
                    RtlQuerySecurityObject(source, info, dest, 84, required),
                    STATUS_SUCCESS
                );
                assert_eq!(required.read_unaligned(), need);
                assert_eq!(&buffer[1..1 + expected.len()], expected);
                assert!(buffer[1 + expected.len()..].iter().all(|&x| x == 0x8b));
                assert_eq!((size[0], size[5], buffer[0]), (0x4f, 0x4f, 0x8b));
                assert_eq!(relative, before);
            }
            assert_eq!(
                RtlQuerySecurityObject(source, 0x10, null_mut(), 0, required),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlQuerySecurityObject(source, 0, null_mut(), 0, null_mut()),
                STATUS_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn private_creation_replacement_and_deletion_preserve_failure_inputs() {
        unsafe {
            let saved = crate::teb::last_error();
            crate::teb::set_last_error(0x71bd);
            let mut object = [0xbau8; 10];
            let slot = object.as_mut_ptr().add(1).cast::<*mut u8>();
            let mut unaligned = [0x94; 18];
            let mapping = unaligned.as_mut_ptr().add(1);
            mapping.cast::<[u32; 4]>().write_unaligned(MAPPING);
            assert_eq!(
                RtlNewSecurityObject(null(), null(), slot, 0, null_mut(), mapping),
                0xc000_007cu32 as i32
            );
            assert_eq!(
                RtlNewSecurityObject(null(), null(), slot, 0, PROCESS_TOKEN, null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlNewSecurityObjectEx(
                    null(),
                    null(),
                    slot,
                    null(),
                    0,
                    0x8000_0000,
                    PROCESS_TOKEN,
                    mapping
                ),
                crate::ntdll::STATUS_NOT_SUPPORTED
            );
            assert_eq!(object, [0xba; 10]);
            assert_eq!(
                RtlNewSecurityObject(null(), null(), slot, 0, PROCESS_TOKEN, mapping),
                STATUS_SUCCESS
            );
            let first = slot.read_unaligned();
            assert_eq!(RtlValidSecurityDescriptor(first), 1);
            let control = first.add(2).cast::<u16>().read_unaligned();
            assert_eq!(control & 0x801f, 0x800f);
            let mut change = [0x88; 42];
            let modify = change.as_mut_ptr().add(1);
            assert_eq!(
                RtlSetSecurityObject(2, modify, slot, mapping, null_mut()),
                STATUS_INVALID_SECURITY_DESCR
            );
            assert_eq!(RtlCreateSecurityDescriptor(modify, 1), STATUS_SUCCESS);
            assert_eq!(
                RtlSetSecurityObject(2, modify, slot, mapping, null_mut()),
                0xc000_005bu32 as i32
            );
            assert_eq!(slot.read_unaligned(), first);
            assert_eq!(
                RtlSetGroupSecurityDescriptor(modify, GROUP.as_ptr(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlSetSecurityObject(2, modify, slot, mapping, null_mut()),
                STATUS_SUCCESS
            );
            let replacement = slot.read_unaligned();
            assert_ne!(first, replacement);
            let mut sid = null_mut();
            let mut defaulted = 1;
            assert_eq!(
                RtlGetGroupSecurityDescriptor(replacement, &mut sid, &mut defaulted),
                STATUS_SUCCESS
            );
            assert_eq!(std::slice::from_raw_parts(sid, GROUP.len()), &GROUP);
            assert_eq!(defaulted, 0);
            assert_eq!(RtlDeleteSecurityObject(slot), STATUS_SUCCESS);
            assert_eq!(slot.read_unaligned(), replacement);
            assert_eq!(
                (object[0], object[9], unaligned[0], unaligned[17]),
                (0xba, 0xba, 0x94, 0x94)
            );
            assert_eq!(crate::teb::last_error(), 0x71bd);
            crate::teb::set_last_error(saved);
        }
    }

    #[test]
    fn instance_reuses_only_a_matching_guest_token_and_unchanged_inputs() {
        unsafe {
            let mut ids = [0xdeu8; 18];
            let old = ids.as_mut_ptr().add(1).cast::<u64>();
            let new = ids.as_mut_ptr().add(9).cast::<u64>();
            let mapping = MAPPING.as_ptr().cast();
            let mut out = std::ptr::dangling_mut::<u8>();
            assert_eq!(
                RtlNewInstanceSecurityObject(
                    0,
                    0,
                    old,
                    new,
                    null(),
                    null(),
                    &mut out,
                    0,
                    1usize as HANDLE,
                    mapping
                ),
                crate::ntdll::STATUS_INVALID_HANDLE
            );
            assert_eq!(ids, [0xde; 18]);
            assert_eq!(out, std::ptr::dangling_mut());
            let id = crate::advapi32::token_modified_id(PROCESS_TOKEN).unwrap();
            for (parent_changed, creator_changed, previous) in
                [(0, 0, id), (1, 0, id), (0, 1, id), (0, 0, id ^ 1)]
            {
                old.write_unaligned(previous);
                new.write_unaligned(!id);
                out = std::ptr::dangling_mut();
                assert_eq!(
                    RtlNewInstanceSecurityObject(
                        parent_changed,
                        creator_changed,
                        old,
                        new,
                        null(),
                        null(),
                        &mut out,
                        0,
                        PROCESS_TOKEN,
                        mapping
                    ),
                    STATUS_SUCCESS
                );
                assert_eq!(new.read_unaligned(), id);
                assert_eq!(old.read_unaligned(), previous);
                assert_eq!((ids[0], ids[17]), (0xde, 0xde));
                if parent_changed == 0 && creator_changed == 0 && previous == id {
                    assert!(out.is_null());
                } else {
                    assert_eq!(RtlValidSecurityDescriptor(out), 1);
                    assert_eq!(RtlDeleteSecurityObject(&mut out), STATUS_SUCCESS);
                }
            }
        }
    }

    #[test]
    fn private_multiple_inheritance_filters_object_types_and_maps_generic_masks() {
        unsafe {
            let target = [0x3cu8; 16];
            let other = [0x6au8; 16];
            let mut types = [0x4bu8; 18];
            let list = types.as_mut_ptr().add(1).cast::<*const u8>();
            list.write_unaligned(other.as_ptr());
            list.add(1).write_unaligned(target.as_ptr());
            let mut acl = [0u8; 48];
            // One inheritable ACCESS_ALLOWED_OBJECT_ACE. Only the
            // inherited-object type GUID is present, starting at byte 20.
            acl[..12].copy_from_slice(&[4, 0, 48, 0, 1, 0, 0, 0, 5, 3, 40, 0]);
            acl[12..16].copy_from_slice(&0x8000_0020u32.to_le_bytes());
            acl[16] = 2;
            acl[20..36].copy_from_slice(&target);
            acl[36..].copy_from_slice(&OWNER);
            let mut bytes = [0u8; 40];
            let parent = bytes.as_mut_ptr();
            assert_eq!(RtlCreateSecurityDescriptor(parent, 1), STATUS_SUCCESS);
            assert_eq!(
                RtlSetDaclSecurityDescriptor(parent, 1, acl.as_ptr(), 0),
                STATUS_SUCCESS
            );
            let mapping = MAPPING.as_ptr().cast();
            let mut child = null_mut();
            assert_eq!(
                RtlNewSecurityObjectWithMultipleInheritance(
                    parent,
                    null(),
                    &mut child,
                    null(),
                    1,
                    0,
                    1,
                    PROCESS_TOKEN,
                    mapping
                ),
                STATUS_INVALID_PARAMETER
            );
            assert!(child.is_null());
            for count in [1, 2] {
                assert_eq!(
                    RtlNewSecurityObjectWithMultipleInheritance(
                        parent,
                        null(),
                        &mut child,
                        list,
                        count,
                        0,
                        1,
                        PROCESS_TOKEN,
                        mapping
                    ),
                    STATUS_SUCCESS
                );
                let mut dacl = null_mut();
                let mut present = 0;
                let mut defaulted = 0;
                assert_eq!(
                    RtlGetDaclSecurityDescriptor(child, &mut present, &mut dacl, &mut defaulted),
                    STATUS_SUCCESS
                );
                assert_eq!(present, 1);
                let ace_count = dacl.add(4).cast::<u16>().read_unaligned();
                if count == 1 {
                    assert_eq!((ace_count, defaulted), (0, 1));
                } else {
                    assert_eq!((ace_count, defaulted), (1, 0));
                    assert_eq!(dacl.add(9).read(), 0x10);
                    assert_eq!(dacl.add(12).cast::<u32>().read_unaligned(), 0x120);
                    assert_eq!(std::slice::from_raw_parts(dacl.add(20), 16), &target);
                    let mut converted = null_mut();
                    assert_eq!(
                        RtlConvertToAutoInheritSecurityObject(
                            parent,
                            child,
                            &mut converted,
                            target.as_ptr(),
                            0,
                            mapping
                        ),
                        STATUS_SUCCESS
                    );
                    assert_ne!(converted, child);
                    assert_eq!(
                        converted.add(2).cast::<u16>().read_unaligned() & 0x1400,
                        0x0400
                    );
                    assert_eq!(RtlDeleteSecurityObject(&mut converted), STATUS_SUCCESS);
                }
                assert_eq!(RtlDeleteSecurityObject(&mut child), STATUS_SUCCESS);
            }
            assert_eq!((types[0], types[17]), (0x4b, 0x4b));
            assert_eq!(acl[9], 3);
            assert_eq!(&acl[12..16], &0x8000_0020u32.to_le_bytes());
        }
    }
}
