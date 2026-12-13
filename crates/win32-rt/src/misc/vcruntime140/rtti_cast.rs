//! Win64 image-relative base descriptors. A dynamic_cast can select a
//! unique object containing the source, or an unambiguous public sibling.
//! Visibility for the first case is relative to the candidate class, while
//! the second uses the complete object. See [expr.dynamic.cast] and the
//! Microsoft rttidata.h definitions of CHD_MULTINH and BCD_HASPCHD.

use super::{
    complete_object, displacement, read_record, rtti_locator, same_descriptor, InvalidException,
    RttiBaseClassDescriptor, RttiClassHierarchyDescriptor,
};

const MULTIPLE_INHERITANCE: u32 = 0x01;
const NOT_VISIBLE: u32 = 0x01;
const AMBIGUOUS: u32 = 0x02;
const PRIVATE_BASE: u32 = 0x04;
const PRIVATE_IN_COMPLETE: u32 = 0x08;
const HAS_HIERARCHY: u32 = 0x40;

struct Hierarchy {
    array: *const i32,
    count: usize,
    multiple: bool,
}

impl Hierarchy {
    unsafe fn read(image: usize, rva: i32) -> Result<Self, InvalidException> {
        let info = read_record::<RttiClassHierarchyDescriptor>(displacement(image, rva)?)?;
        let array = displacement(image, info.p_base_class_array)?;
        let count = info.num_base_classes as usize;
        let size = count
            .checked_mul(size_of::<i32>())
            .ok_or(InvalidException)?;
        if crate::kernel32::memory::inaccessible(array, size, false).is_some() {
            return Err(InvalidException);
        }
        Ok(Self {
            array: array as *const i32,
            count,
            multiple: info.attributes & MULTIPLE_INHERITANCE != 0,
        })
    }

    unsafe fn at(
        &self,
        image: usize,
        index: usize,
    ) -> Result<(usize, RttiBaseClassDescriptor), InvalidException> {
        if index >= self.count {
            return Err(InvalidException);
        }
        let rva = self.array.add(index).read_unaligned();
        let address = displacement(image, rva)?;
        Ok((address, read_record(address)?))
    }
}

impl RttiBaseClassDescriptor {
    fn public(&self) -> bool {
        self.attributes & (NOT_VISIBLE | PRIVATE_BASE | PRIVATE_IN_COMPLETE) == 0
    }

    unsafe fn subobject(&self, complete: usize) -> Result<usize, InvalidException> {
        crate::ucrt::cxx::adjust_pointer(complete, self.where_pmd)
    }
}

pub(super) unsafe fn dynamic_cast(
    object: usize,
    vfdelta: i32,
    source: usize,
    destination: usize,
) -> Result<Option<usize>, InvalidException> {
    let (locator, image) = rtti_locator(object)?;
    let complete = complete_object(object, locator.offset, locator.cd_offset)?;
    let classes = Hierarchy::read(image, locator.p_class_descriptor)?;
    let source_object = if classes.multiple && source != 0 {
        object
            .checked_add_signed(-(vfdelta as isize))
            .ok_or(InvalidException)?
    } else {
        object
    };
    let mut containing = None;
    let mut downcast = None;
    let mut sibling = None;
    let mut source_public = false;
    let mut sibling_ambiguous = false;

    // The base array is in preorder. Each occurrence of the destination
    // starts a disjoint range covering exactly its own base subobjects.
    for index in 0..classes.count {
        let (address, base) = classes.at(image, index)?;
        let descriptor = displacement(image, base.p_type_descriptor)?;
        if same_descriptor(descriptor, destination)? {
            containing = Some((index, address, base));
            if base.public() && base.attributes & AMBIGUOUS == 0 {
                let object = base.subobject(complete)?;
                // Some direct callers only provide a destination. Preserve
                // Wine's public base lookup without dereferencing a null type.
                if source == 0 {
                    return Ok(Some(object));
                }
                sibling_ambiguous |= sibling.replace(object).is_some_and(|prior| prior != object);
            }
        }
        if source == 0
            || !same_descriptor(descriptor, source)?
            || (classes.multiple && base.subobject(complete)? != source_object)
        {
            continue;
        }
        source_public |= base.public();
        let Some((start, address, target)) = containing else {
            continue;
        };
        let relative = index - start;
        if relative == 0 || relative > target.num_contained_bases as usize {
            continue;
        }
        let visible = if start == 0 {
            base.public()
        } else if target.attributes & HAS_HIERARCHY != 0 {
            // A class can be private in the complete object but still
            // publicly contain the specific subobject we started from.
            let field = address
                .checked_add(size_of::<RttiBaseClassDescriptor>())
                .ok_or(InvalidException)?;
            let nested = Hierarchy::read(image, read_record(field)?)?;
            nested.at(image, relative)?.1.public()
        } else {
            // Old descriptors have no local hierarchy. The Win64 runtime
            // checks complete-object visibility only for a root downcast.
            true
        };
        if visible {
            let object = target.subobject(complete)?;
            if downcast
                .replace(object)
                .is_some_and(|prior| prior != object)
            {
                return Ok(None);
            }
        }
    }
    Ok(if source_public && !sibling_ambiguous {
        downcast.or(sibling)
    } else {
        downcast
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Two Chain subobjects each contain one Base. A third Peer base
    // can cross-cast, but cannot choose between the two Chain objects.
    #[test]
    fn repeated_bases_use_source_identity_and_candidate_relative_visibility() {
        #[repr(align(16))]
        struct Image([u8; 1024]);
        let mut image = Image([0; 1024]);
        unsafe {
            let base = image.0.as_mut_ptr().add(1);
            let class = |id: usize| base.add(0x200 + 24 * id);
            for id in 0..4 {
                let mut name = *b".?AVa@@\0";
                name[4] += id as u8;
                class(id).add(16).cast::<[u8; 8]>().write(name);
            }
            // The complete hierarchy occupies records 0..6 and the
            // hierarchy of Chain itself occupies records 6..8.
            base.add(0x40)
                .cast::<[u32; 4]>()
                .write_unaligned([0, 5, 6, 0x60]);
            base.add(0x50)
                .cast::<[u32; 4]>()
                .write_unaligned([0, 0, 2, 0x78]);
            let entry = |index: usize| base.add(0x100 + index * 32).cast::<[i32; 7]>();
            for (i, (ty, count, offset, flags)) in [
                (0, 5, 0, 0),
                (1, 1, 0, 2),
                (2, 0, 0, 2),
                (1, 1, 8, 2),
                (2, 0, 8, 2),
                (3, 0, 16, 0),
                (1, 1, 0, 0),
                (2, 0, 0, 0),
            ]
            .into_iter()
            .enumerate()
            {
                base.add(0x60 + i * 4)
                    .cast::<i32>()
                    .write_unaligned(0x100 + i as i32 * 32);
                entry(i).write_unaligned([
                    0x200 + ty * 24,
                    count,
                    offset,
                    -1,
                    0,
                    flags | 0x40,
                    0x50,
                ]);
            }
            let object = base.add(0x300);
            let locator = base.add(0x20);
            let vtable = base.add(0x90);
            vtable.cast::<*mut u8>().write_unaligned(locator);
            let cast = |offset: usize, src: usize, dst: usize| {
                locator.cast::<[u32; 6]>().write_unaligned([
                    1,
                    offset as u32,
                    0,
                    0x200,
                    0x40,
                    0x20,
                ]);
                let vfptr = object.add(offset);
                vfptr.cast::<*mut u8>().write_unaligned(vtable.add(8));
                dynamic_cast(vfptr as usize, 0, class(src) as usize, class(dst) as usize)
                    .unwrap()
                    .map(|address| address - object as usize)
            };
            assert_eq!(cast(0, 2, 1), Some(0));
            assert_eq!(cast(8, 2, 1), Some(8));
            assert_eq!(cast(16, 3, 1), None);
            assert_eq!(cast(8, 2, 3), Some(16));

            // Hide the second branch in the complete object. Its own
            // public base still permits the downcast, but no cross-cast.
            entry(4).cast::<u32>().add(5).write_unaligned(NOT_VISIBLE);
            assert_eq!(cast(8, 2, 1), Some(8));
            assert_eq!(cast(8, 2, 3), None);
            entry(7).cast::<u32>().add(5).write_unaligned(PRIVATE_BASE);
            assert_eq!(cast(8, 2, 1), None);

            // A shared source reached from two distinct targets is ambiguous.
            entry(7).cast::<u32>().add(5).write_unaligned(0);
            entry(2).cast::<i32>().add(2).write_unaligned(8);
            assert_eq!(cast(8, 2, 1), None);
        }
    }
}
