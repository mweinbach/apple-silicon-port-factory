// Adapted from Wine 12.0-rc2 dlls/msvcp90/cxx.h (DEFINE_RTTI_DATA2,
// __ASM_VTABLE, CREATE_TYPE_INFO_VTABLE) and dlls/msvcp90/ios.c.
// Copyright 2012 Piotr Caban for CodeWeavers (cxx.h)
// Copyright 2011 Piotr Caban for CodeWeavers (ios.c)
// SPDX-License-Identifier: LGPL-2.1-or-later

//! MSVC x64 RTTI for a public nonvirtual chain, or an iostream hierarchy.
//! The descriptor RVAs are relative to the individual table, resolved using
//! the signature-1 complete object locator stored immediately before slot 0.

use crate::Ptr;
use std::cell::UnsafeCell;
use std::mem::{offset_of, size_of};
use std::ptr;

#[repr(C)]
struct TypeDescriptor {
    vtable: Ptr,
    // __std_type_info_name can fill this cache even on a static descriptor.
    cached: UnsafeCell<*mut u8>,
    name: [u8; 128],
}

// Access to the cache is controlled by the CRT. No Rust reference to its
// contents is exposed, and all the other fields are immutable after setup.
unsafe impl Sync for TypeDescriptor {}

#[repr(C)]
pub(crate) struct Table<const SLOTS: usize, const TYPES: usize, const STREAM: usize = 0> {
    // Reserve RVA zero for null pointers.
    reserved: u32,
    // Each base sees the suffix of the chain starting at that base.
    bases: [u32; TYPES],
    descriptors: [[u32; 7]; TYPES],
    hierarchies: [[u32; 4]; TYPES],
    stream: [StreamBases; STREAM],
    locator: [u32; 6],
    types: [TypeDescriptor; TYPES],
    locator_ptr: Ptr,
    pub(crate) slots: [Ptr; SLOTS],
}

impl<const SLOTS: usize, const TYPES: usize, const STREAM: usize> Table<SLOTS, TYPES, STREAM> {
    pub(crate) const fn descriptor(&self, index: usize) -> *const u8 {
        ptr::addr_of!(self.types[index]).cast()
    }

    /// `base` must be the address of the destination static. Names start
    /// with the most derived type, include the leading '.', and omit the NUL.
    pub(crate) const fn new(base: *const Self, names: [&[u8]; TYPES], slots: [Ptr; SLOTS]) -> Self {
        assert!(SLOTS != 0 && TYPES != 0 && size_of::<Self>() <= i32::MAX as usize);
        assert!(offset_of!(Self, slots) == offset_of!(Self, locator_ptr) + size_of::<Ptr>());
        let locator = offset_of!(Self, locator);
        let td = offset_of!(Self, types);
        let ch = offset_of!(Self, hierarchies);
        let type_vptr = (&raw const TYPE_INFO)
            .cast::<u8>()
            .wrapping_add(offset_of!(Table<1, 1>, slots));
        let mut table = Self {
            reserved: 0,
            bases: [0; TYPES],
            descriptors: [[0; 7]; TYPES],
            hierarchies: [[0; 4]; TYPES],
            stream: [StreamBases::EMPTY; STREAM],
            locator: [1, 0, 0, td as u32, ch as u32, locator as u32],
            types: [const {
                TypeDescriptor {
                    vtable: Ptr(ptr::null()),
                    cached: UnsafeCell::new(ptr::null_mut()),
                    name: [0; 128],
                }
            }; TYPES],
            locator_ptr: Ptr(base.cast::<u8>().wrapping_add(locator).cast()),
            slots,
        };
        let mut i = 0;
        while i < TYPES {
            let count = (TYPES - i) as u32;
            let hierarchy = ch + i * size_of::<[u32; 4]>();
            let desc = offset_of!(Self, descriptors) + i * size_of::<[u32; 7]>();
            let type_desc = td + i * size_of::<TypeDescriptor>();
            let array = offset_of!(Self, bases) + i * size_of::<u32>();
            table.bases[i] = desc as u32;
            // PMD { 0, -1, 0 }, BCD_HASPCHD.
            table.descriptors[i] = [
                type_desc as u32,
                count - 1,
                0,
                u32::MAX,
                0,
                0x40,
                hierarchy as u32,
            ];
            table.hierarchies[i] = [0, 0, count, array as u32];
            let name = names[i];
            assert!(name.len() > 1 && name[0] == b'.' && name.len() < 128);
            table.types[i].vtable = Ptr(type_vptr.cast());
            let mut j = 0;
            while j < name.len() {
                assert!(name[j] != 0);
                table.types[i].name[j] = name[j];
                j += 1;
            }
            i += 1;
        }
        table
    }
}

// Stream classes have the vptr inside the shared basic_ios virtual base.
// The x64 layout is confirmed by Wine's VBTABLE_BASIC_IOS_ENTRY with
// BASIC_IOS_VTORDISP and Clang's MSVC ABI with -vtordisp-mode=2. Preserve
// independent RTTI for the non-virtual hierarchy of basic_ios itself.
#[repr(C)]
#[derive(Clone, Copy)]
struct StreamBases {
    adjusted: [[u32; 7]; 4],
    input: [u32; 5],
    output: [u32; 5],
    both: [u32; 10],
    derived: [u32; 11],
}

impl StreamBases {
    const EMPTY: Self = Self {
        adjusted: [[0; 7]; 4],
        input: [0; 5],
        output: [0; 5],
        both: [0; 10],
        derived: [0; 11],
    };
}

const IOS_BASE: &[u8] = b".?AVios_base@std@@";
const IOSB: &[u8] = b".?AV?$_Iosb@H@std@@";

pub(super) type StreamTable<const SLOTS: usize = 1> = Table<SLOTS, 4, 1>;
pub(super) type IostreamTable<const SLOTS: usize = 1> = Table<SLOTS, 6, 1>;
pub(super) type DerivedStreamTable = Table<1, 5, 1>;
pub(super) type DerivedIostreamTable = Table<1, 7, 1>;

impl<const SLOTS: usize, const TYPES: usize> Table<SLOTS, TYPES, 1> {
    const fn virtual_ios(&mut self, offset: u32) -> [u32; 3] {
        // VS2012 adds two reserved vtordisp entries to the vtable.
        assert!(SLOTS == 1 || SLOTS == 3);
        self.locator[1] = offset;
        self.locator[2] = 4; // vtordisp immediately before basic_ios
        let start = offset_of!(Self, stream) + offset_of!(StreamBases, adjusted);
        let mut virtuals = [0; 3];
        let mut i = 0;
        while i < 3 {
            let mut descriptor = self.descriptors[TYPES - 3 + i];
            // Use vbtable entry 1 at displacement 4, via vbptr at offset 0.
            descriptor[3] = 0;
            descriptor[4] = 4;
            if i == 0 {
                descriptor[5] |= 0x10; // BCD_VBOFCONTOBJ
            }
            self.stream[0].adjusted[i] = descriptor;
            virtuals[i] = (start + i * size_of::<[u32; 7]>()) as u32;
            i += 1;
        }
        virtuals
    }
}

impl<const SLOTS: usize> StreamTable<SLOTS> {
    /// VC6 through VC10 have no vtordisp before their virtual basic_ios.
    pub(super) const fn legacy_stream(
        base: *const Self,
        offset: u32,
        names: [&[u8]; 2],
        slots: [Ptr; SLOTS],
    ) -> Self {
        assert!(SLOTS == 1 && (offset == 8 || offset == 0x10));
        let mut table = Self::stream(base, offset + 8, names, slots);
        table.locator[1] = offset;
        table.locator[2] = 0;
        table
    }

    /// Names are basic_istream or basic_ostream, then the matching basic_ios.
    pub(super) const fn stream(
        base: *const Self,
        offset: u32,
        names: [&[u8]; 2],
        slots: [Ptr; SLOTS],
    ) -> Self {
        assert!(offset == 0x10 || offset == 0x18);
        let mut table = Self::new(base, [names[0], names[1], IOS_BASE, IOSB], slots);
        let [ios, base, iosb] = table.virtual_ios(offset);
        table.stream[0].input = [table.bases[0], ios, base, iosb, 0];
        table.hierarchies[0][3] =
            (offset_of!(Self, stream) + offset_of!(StreamBases, input)) as u32;
        table
    }
}

impl<const SLOTS: usize> IostreamTable<SLOTS> {
    pub(super) const fn legacy_iostream(
        base: *const Self,
        names: [&[u8]; 4],
        slots: [Ptr; SLOTS],
    ) -> Self {
        assert!(SLOTS == 1);
        let mut table = Self::iostream(base, names, slots);
        table.locator[1] = 0x18;
        table.locator[2] = 0;
        table
    }

    /// Names are basic_iostream, basic_istream, basic_ostream and basic_ios.
    pub(super) const fn iostream(
        base: *const Self,
        names: [&[u8]; 4],
        slots: [Ptr; SLOTS],
    ) -> Self {
        let mut table = Self::new(
            base,
            [names[0], names[1], names[2], names[3], IOS_BASE, IOSB],
            slots,
        );
        table.diamond(0, 0x20);
        table
    }
}

impl<const SLOTS: usize, const TYPES: usize> Table<SLOTS, TYPES, 1> {
    const fn diamond(&mut self, root: usize, offset: u32) {
        let [ios, base, iosb] = self.virtual_ios(offset);
        let stream = offset_of!(Self, stream);
        let adjusted = stream + offset_of!(StreamBases, adjusted);
        let shifted_out = (adjusted + 3 * size_of::<[u32; 7]>()) as u32;
        // Both branches lead to the same virtual base. Only the nonvirtual
        // basic_ostream base is shifted in the complete object.
        self.descriptors[root][1] = 8;
        self.descriptors[root + 1][1] = 3;
        let both = self.bases[root];
        let input = self.bases[root + 1];
        let output = self.bases[root + 2];
        self.stream[0].adjusted[3] = self.descriptors[root + 2];
        self.stream[0].adjusted[3][2] = 0x10;
        self.stream[0].input = [input, ios, base, iosb, 0];
        self.stream[0].output = [output, ios, base, iosb, 0];
        self.stream[0].both = [
            both,
            input,
            ios,
            base,
            iosb,
            shifted_out,
            ios,
            base,
            iosb,
            0,
        ];
        // CHD_MULTINH | CHD_VIRTINH on the complete diamond.
        self.hierarchies[root] = [0, 3, 9, (stream + offset_of!(StreamBases, both)) as u32];
        self.hierarchies[root + 1] = [0, 0, 4, (stream + offset_of!(StreamBases, input)) as u32];
        self.hierarchies[root + 2] = [0, 0, 4, (stream + offset_of!(StreamBases, output)) as u32];
    }
}

// One further nonvirtual base precedes a string or file stream's virtual
// basic_ios. The emitted MSVC ABI includes basic_iostream itself in the
// duplex chain, as well as both paths to basic_ios.
impl DerivedStreamTable {
    pub(super) const fn legacy_derived_stream(
        base: *const Self,
        offset: u32,
        names: [&[u8]; 3],
        slots: [Ptr; 1],
    ) -> Self {
        let mut table = Self::new(base, [names[0], names[1], names[2], IOS_BASE, IOSB], slots);
        let [ios, base, iosb] = table.virtual_ios(offset);
        table.locator[2] = 0;
        let stream = offset_of!(Self, stream);
        let [derived, parent, ..] = table.bases;
        table.stream[0].input = [parent, ios, base, iosb, 0];
        table.stream[0].derived = [derived, parent, ios, base, iosb, 0, 0, 0, 0, 0, 0];
        table.hierarchies[0][3] = (stream + offset_of!(StreamBases, derived)) as u32;
        table.hierarchies[1][3] = (stream + offset_of!(StreamBases, input)) as u32;
        table
    }
}

impl DerivedIostreamTable {
    pub(super) const fn legacy_derived_iostream(
        base: *const Self,
        offset: u32,
        names: [&[u8]; 5],
        slots: [Ptr; 1],
    ) -> Self {
        let mut table = Self::new(
            base,
            [
                names[0], names[1], names[2], names[3], names[4], IOS_BASE, IOSB,
            ],
            slots,
        );
        table.diamond(1, offset);
        table.locator[2] = 0;
        table.descriptors[0][1] = 9;
        table.stream[0].derived[0] = table.bases[0];
        let mut i = 0;
        while i < 9 {
            table.stream[0].derived[1 + i] = table.stream[0].both[i];
            i += 1;
        }
        table.hierarchies[0] = [
            0,
            3,
            10,
            (offset_of!(Self, stream) + offset_of!(StreamBases, derived)) as u32,
        ];
        table
    }
}

static TYPE_INFO: Table<1, 1> = Table::new(
    &raw const TYPE_INFO,
    [b".?AVtype_info@@"],
    [Ptr(type_info_deleting_dtor as *const ())],
);

// Use the address stored in the guest-visible data, including when LLVM
// materializes multiple copies of the same function in separate units.
pub(crate) fn register_slots(slots: &[Ptr]) {
    for slot in slots {
        let addr = unsafe { ptr::read_volatile(&slot.0) } as usize;
        if addr != 0 {
            crate::register_native_va(addr as u64, addr);
        }
    }
}

pub(super) fn register_static_vtables() {
    register_slots(&TYPE_INFO.slots);
}

/// MSVC deleting destructor. Arrays have a pointer-sized cookie and are
/// destroyed back to front. Check the cookie against the CRT allocation
/// before following it, since a guest may supply a corrupt count.
pub(crate) unsafe fn deleting_dtor<T>(
    this: *mut T,
    flags: u32,
    mut destroy: impl FnMut(*mut T),
) -> *mut T {
    if this.is_null() {
        return this;
    }
    if flags & 2 != 0 {
        let cookie = this.cast::<usize>().wrapping_sub(1);
        let Some(bytes) =
            crate::heap::size(cookie.cast()).and_then(|size| size.checked_sub(size_of::<usize>()))
        else {
            return ptr::null_mut();
        };
        let count = cookie.read_unaligned();
        if size_of::<T>() == 0 || count > bytes / size_of::<T>() {
            return ptr::null_mut();
        }
        for i in (0..count).rev() {
            destroy(this.add(i));
        }
        crate::ucrt::heap::free(cookie.cast());
    } else {
        destroy(this);
        if flags & 1 != 0 {
            crate::ucrt::heap::free(this.cast());
        }
    }
    this
}

unsafe extern "win64" fn type_info_deleting_dtor(
    this: *mut TypeDescriptor,
    flags: u32,
) -> *mut TypeDescriptor {
    deleting_dtor(this, flags, |td| {
        let cache = ptr::addr_of_mut!((*td).cached).cast::<*mut u8>();
        let name = cache.read_unaligned();
        // Modern CRT names point inside an SLIST node and are released by
        // __std_type_info_destroy_list. Only a standalone legacy cache
        // allocation belongs directly to this descriptor.
        if !name.is_null() && crate::heap::is_ours(name.cast()) {
            crate::ucrt::heap::free(name.cast());
        }
        cache.write_unaligned(ptr::null_mut());
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::vcruntime140::{__RTDynamicCast, __RTtypeid};
    use std::ffi::CStr;

    #[test]
    fn complete_object_locator_and_public_base_chain_resolve_from_an_odd_address() {
        static DERIVED: Table<1, 3> = Table::new(
            &raw const DERIVED,
            [b".?AVDerived@@", b".?AVMiddle@@", b".?AVBase@@"],
            [Ptr(type_info_deleting_dtor as *const ())],
        );
        static BASE: Table<1, 1> = Table::new(
            &raw const BASE,
            [b".?AVBase@@"],
            [Ptr(type_info_deleting_dtor as *const ())],
        );
        unsafe {
            let mut storage = [0u64; 2];
            let object = storage.as_mut_ptr().cast::<u8>().add(1);
            object
                .cast::<*const Ptr>()
                .write_unaligned(DERIVED.slots.as_ptr());
            let td = __RTtypeid(object);
            assert_eq!(td, DERIVED.descriptor(0));
            assert_eq!(
                CStr::from_ptr(td.add(16).cast()).to_bytes(),
                b".?AVDerived@@"
            );
            assert_eq!(__RTtypeid(td.cast_mut()), TYPE_INFO.descriptor(0));
            assert_eq!(
                __RTDynamicCast(object, 0, td, DERIVED.descriptor(1), 0),
                object
            );
            // Different descriptors for the same decorated name must match.
            assert_ne!(DERIVED.descriptor(2), BASE.descriptor(0));
            assert_eq!(
                __RTDynamicCast(object, 0, td, BASE.descriptor(0), 0),
                object
            );
            assert!(__RTDynamicCast(object, 0, td, TYPE_INFO.descriptor(0), 0).is_null());
        }
    }

    #[test]
    fn virtual_base_casts_follow_the_istream_and_ostream_branches() {
        static STREAM: StreamTable = StreamTable::stream(
            &raw const STREAM,
            0x18,
            [b".?AVInput@@", b".?AVIos@@"],
            [Ptr(type_info_deleting_dtor as *const ())],
        );
        static BOTH: IostreamTable = IostreamTable::iostream(
            &raw const BOTH,
            [b".?AVBoth@@", b".?AVInput@@", b".?AVOutput@@", b".?AVIos@@"],
            [Ptr(type_info_deleting_dtor as *const ())],
        );
        unsafe {
            let in_vb = [0i32, 0x20];
            let out_vb = [0i32, 0x10];
            let mut storage = [0u64; 8];
            let object = storage.as_mut_ptr().cast::<u8>().add(1);
            let out = object.add(0x10);
            let ios = object.add(0x20);
            object.cast::<*const i32>().write_unaligned(in_vb.as_ptr());
            out.cast::<*const i32>().write_unaligned(out_vb.as_ptr());
            ios.cast::<*const Ptr>()
                .write_unaligned(BOTH.slots.as_ptr());
            let td = __RTtypeid(ios);
            assert_eq!(td, BOTH.descriptor(0));
            // __RTDynamicCast receives the address of the vfptr. Its
            // vfdelta measures the distance from the static source
            // subobject to the vfptr, even for a cross-cast.
            let src_ios = BOTH.descriptor(3);
            assert!(__RTDynamicCast(ios, 0, td, STREAM.descriptor(0), 0).is_null());
            assert_eq!(
                __RTDynamicCast(ios, 0, src_ios, STREAM.descriptor(0), 0),
                object
            );
            assert_eq!(__RTDynamicCast(ios, 0x20, td, BOTH.descriptor(2), 0), out);
            assert_eq!(
                __RTDynamicCast(ios, 0x10, BOTH.descriptor(2), STREAM.descriptor(0), 0),
                object
            );
            for i in 3..6 {
                assert_eq!(__RTDynamicCast(ios, 0x20, td, BOTH.descriptor(i), 0), ios);
            }
            // While constructing basic_istream within basic_iostream, its
            // virtual base lives eight bytes beyond its standalone position.
            ios.sub(4).cast::<i32>().write_unaligned(8);
            ios.cast::<*const Ptr>()
                .write_unaligned(STREAM.slots.as_ptr());
            let td = __RTtypeid(ios);
            assert_eq!(td, STREAM.descriptor(0));
            assert_eq!(__RTDynamicCast(ios, 0, STREAM.descriptor(1), td, 0), object);
            assert_eq!(__RTDynamicCast(ios, 0x20, td, STREAM.descriptor(1), 0), ios);
        }
    }

    #[test]
    fn pre_vc11_streams_do_not_interpret_the_vbptr_as_a_displacement() {
        static OUT: StreamTable = StreamTable::legacy_stream(
            &raw const OUT,
            8,
            [b".?AVOutput@@", b".?AVIos@@"],
            [Ptr(type_info_deleting_dtor as *const ())],
        );
        static BOTH: IostreamTable = IostreamTable::legacy_iostream(
            &raw const BOTH,
            [b".?AVBoth@@", b".?AVInput@@", b".?AVOutput@@", b".?AVIos@@"],
            [Ptr(type_info_deleting_dtor as *const ())],
        );
        unsafe {
            let input_vb = [0i32, 0x18];
            let output_vb = [0i32, 8];
            let mut storage = [0u64; 6];
            let object = storage.as_mut_ptr().cast::<u8>().add(3);
            let out = object.add(0x10);
            let ios = object.add(0x18);
            object
                .cast::<*const i32>()
                .write_unaligned(input_vb.as_ptr());
            out.cast::<*const i32>().write_unaligned(output_vb.as_ptr());
            ios.cast::<*const Ptr>()
                .write_unaligned(BOTH.slots.as_ptr());
            let td = __RTtypeid(ios);
            assert_eq!(td, BOTH.descriptor(0));
            assert_eq!(
                __RTDynamicCast(ios, 0, BOTH.descriptor(3), OUT.descriptor(0), 0),
                out
            );
            assert_eq!(__RTDynamicCast(ios, 0x18, td, OUT.descriptor(1), 0), ios);
            ios.cast::<*const Ptr>().write_unaligned(OUT.slots.as_ptr());
            let td = __RTtypeid(ios);
            assert_eq!(__RTDynamicCast(ios, 8, td, td, 0), out);
        }
    }

    #[test]
    fn vector_deletion_bounds_checks_the_cookie_and_visits_elements_in_reverse() {
        unsafe {
            let block = crate::ucrt::heap::calloc(4, size_of::<usize>()).cast::<usize>();
            assert!(!block.is_null());
            block.write_unaligned(usize::MAX);
            let first = block.add(1);
            let mut seen = Vec::new();
            assert!(deleting_dtor(first, 2, |p| seen.push(p.read_unaligned())).is_null());
            assert!(seen.is_empty());
            block.write_unaligned(3);
            for i in 0..3 {
                first.add(i).write_unaligned(i);
            }
            assert_eq!(
                deleting_dtor(first, 2, |p| seen.push(p.read_unaligned())),
                first
            );
            assert_eq!(seen, [2, 1, 0]);
        }
    }
}
