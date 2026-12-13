//! PNum[3] and Pair[2] follow the Win64 descriptors emitted by the
//! pinned WIDL -Os client generator for local test IDL. Wire images are
//! independently packed with all inline IDs before any pointer data.

use super::*;

const NUMBERS: [u8; 18] = [
    0x21, 3, 3, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x12, 8, 8, 0x5c, 0x5c, 0x5b,
];

const PAIRS: [u8; 40] = [
    0x1a, 3, 24, 0, 0, 0, 8, 0, 6, 0x42, 0x36, 0x36, 0x5c, 0x5b, 0x12, 8, 8, 0x5c, 0x12, 8, 0x25,
    0x5c, 0x21, 3, 2, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x4c, 0, 0xdc, 0xff, 0x5c,
    0x5b,
];

#[test]
fn pointer_array_aligns_ids_and_borrows_only_the_input_extent() {
    unsafe {
        let mut raw = [0u8; 401];
        let stub = raw.as_mut_ptr().add(1) as usize;
        let mut wire = [u32::MAX; 8];
        let start = wire.as_mut_ptr() as usize;
        init(stub, start, 24);
        set(stub, LENGTH, 1u32);
        set(stub, BUFFER, start + 1);
        let values = [0x1234_5678u32, 0x90ab_cdef];
        let input = [values.as_ptr() as usize, 0, values.as_ptr().add(1) as usize];
        let format = NUMBERS.as_ptr();
        let data = input.as_ptr().cast();
        rpc::NdrComplexArrayBufferSize(stub as _, data, format);
        assert_eq!(read::<u32>(stub, LENGTH), Ok(24));
        assert_eq!(read::<usize>(stub, MAX_COUNT), Ok(3));
        assert_eq!(read::<[u32; 2]>(stub, OFFSET), Ok([0, 3]));
        assert!(rpc::NdrComplexArrayMarshall(stub as _, data, format).is_null());
        assert_eq!(
            wire,
            [
                255,
                0x20000,
                0,
                0x20004,
                values[0],
                values[1],
                u32::MAX,
                u32::MAX
            ]
        );
        assert_eq!(read::<usize>(stub, BUFFER), Ok(start + 24));
        set(stub, MEMORY_SIZE, 7u32);
        set(stub, BUFFER, start + 1);
        set(stub, END, 0usize);
        assert_eq!(rpc::NdrComplexArrayMemorySize(stub as _, format), 31);
        assert_eq!(read::<usize>(stub, BUFFER), Ok(start + 24));
        let mut output = [0xa5u8; 26];
        let destination = output.as_mut_ptr().add(1);
        let mut slot = destination;
        set(stub, BUFFER, start + 1);
        assert!(rpc::NdrComplexArrayUnmarshall(stub as _, &mut slot, format, 0).is_null());
        assert_eq!(slot, destination);
        assert_eq!(
            read::<[usize; 3]>(slot as _, 0),
            Ok([start + 16, 0, start + 20])
        );
        rpc::NdrClearOutParameters(stub as _, format, slot.cast());
        assert_eq!(&output[1..25], &[0u8; 24]);
        assert_eq!((output[0], output[25]), (0xa5, 0xa5));
        assert_eq!(&wire[4..6], &values);
    }
}

#[test]
fn embedded_records_share_one_queue_and_release_every_owned_child() {
    unsafe {
        let mut raw = [0u8; 400];
        let mut wire = [u32::MAX; 17];
        let start = wire.as_mut_ptr() as usize;
        let stub = raw.as_mut_ptr() as usize;
        init(stub, start, 64);
        let value = 0x1234_5678u32;
        let first = [0x41u16, 0x42, 0];
        let second = [0x20acu16, 0];
        let input = [
            0xffff_ffff_ffff_1234usize,
            ptr::addr_of!(value) as usize,
            first.as_ptr() as usize,
            0xffff_ffff_ffff_beef,
            0,
            second.as_ptr() as usize,
        ];
        let format = PAIRS.as_ptr().add(22);
        let data = input.as_ptr().cast();
        rpc::NdrComplexArrayBufferSize(stub as _, data, format);
        assert_eq!(read::<u32>(stub, LENGTH), Ok(64));
        assert!(rpc::NdrComplexArrayMarshall(stub as _, data, format).is_null());
        let expected = [
            0x1234u32,
            0x20000,
            0x20004,
            0xbeef,
            0,
            0x20008,
            value,
            3,
            0,
            3,
            0x0042_0041,
            0,
            2,
            0,
            2,
            0x20ac,
            u32::MAX,
        ];
        assert_eq!(wire, expected);
        assert_eq!(read::<usize>(stub, MAX_COUNT), Ok(2));
        assert_eq!(read::<u16>(stub, UNIQUE_COUNT), Ok(3));
        set(stub, BUFFER, start);
        assert_eq!(rpc::NdrComplexArrayMemorySize(stub as _, format), 48);
        set(stub, IS_CLIENT, 1u8);
        set(stub, BUFFER, start);
        let mut output = [0usize; 6];
        let mut slot = output.as_mut_ptr().cast::<u8>();
        wire[15] |= 0x10000;
        assert_eq!(
            super::super::unmarshal(
                stub,
                ptr::addr_of_mut!(slot) as usize,
                format as usize,
                false
            ),
            Err(INVALID_BOUND)
        );
        assert_eq!(output, [0; 6]);
        assert_eq!(read::<usize>(stub, BUFFER), Ok(start));
        assert_eq!(read::<usize>(stub, MEMORY_LIST), Ok(0));

        let mut desc = [0usize; 19];
        desc[8] = PAIRS.as_ptr() as usize;
        set(stub, 168, desc.as_ptr() as usize);
        for (index, &word) in expected[..16].iter().enumerate() {
            wire[index] = match index {
                0 | 3 | 10 | 11 | 15 => ((word & 0xff00_ff00) >> 8) | ((word & 0x00ff_00ff) << 8),
                _ => word.to_be(),
            };
        }
        let foreign = wire;
        for n in 0..64 {
            assert!(
                rpc::ndr::convert::convert_type(stub, format as usize, start, start + n).is_err()
            );
            assert_eq!(wire, foreign);
        }
        assert_eq!(
            rpc::ndr::convert::convert_type(stub, format as usize, start, start + 64),
            Ok(start + 64)
        );
        assert_eq!(wire, expected);
        assert!(rpc::NdrComplexArrayUnmarshall(stub as _, &mut slot, format, 0).is_null());
        let [tag, scalar, text1, tag2, absent, text2] = output;
        assert_eq!((tag, tag2, absent), (0x1234, 0xbeef, 0));
        assert_eq!(read::<u32>(scalar, 0), Ok(value));
        assert_eq!(read::<[u16; 3]>(text1, 0), Ok(first));
        assert_eq!(read::<[u16; 2]>(text2, 0), Ok(second));
        for p in [scalar, text1, text2] {
            assert!(crate::heap::size(p as _).is_some());
        }
        rpc::NdrComplexArrayFree(stub as _, slot, format);
        for p in [scalar, text1, text2] {
            assert_eq!(crate::heap::size(p as _), None);
        }
        assert_eq!(wire, expected);
    }
}

#[test]
fn robust_array_descriptor_requires_complete_fixed_pointer_fields() {
    unsafe {
        let mut raw = [0u8; 400];
        let mut wire = [u32::MAX; 4];
        let stub = raw.as_mut_ptr() as usize;
        let start = wire.as_mut_ptr() as usize;
        init(stub, start, 16);
        set(stub, 96, 2u8);
        let mut robust = [
            0x21u8, 3, 2, 0, 0xff, 0xff, 0xff, 0xff, 0, 0, 0xff, 0xff, 0xff, 0xff, 0, 0, 0x12, 8,
            8, 0x5c, 0x5c, 0x5b,
        ];
        let value = 44u32;
        let input = [ptr::addr_of!(value) as usize; 2];
        let data = input.as_ptr() as usize;
        let format = robust.as_mut_ptr() as usize;
        for (i, bad) in [
            (1, 7u8),
            (2, 0),
            (4, 0x28),
            (8, 1),
            (10, 0x28),
            (14, 1),
            (17, 0x10),
            (21, 0x5c),
        ] {
            let old = robust[i];
            robust[i] = bad;
            assert!(super::super::marshal(stub, data, format).is_err());
            assert_eq!(read::<usize>(stub, BUFFER), Ok(start));
            assert_eq!(wire, [u32::MAX; 4]);
            robust[i] = old;
        }
        set(stub, 88, start);
        assert_eq!(super::super::marshal(stub, data, format), Err(UNSUPPORTED));
        set(stub, 88, 0usize);
        super::super::marshal(stub, data, format).unwrap();
        assert_eq!(wire, [0x20000, 0x20004, 44, 44]);
    }
}

#[test]
fn conformant_pointer_arrays_compare_the_independent_size_slot_before_writing() {
    unsafe {
        let mut raw = [0u8; 401];
        let stub = raw.as_mut_ptr().add(1) as usize;
        let mut wire = [u32::MAX; 8];
        let start = wire.as_mut_ptr() as usize;
        init(stub, start, 28);
        let desc = [
            0x21u8, 3, 0, 0, 0x28, 0, 8, 0, 1, 0, // early size_is LONG at StackTop + 8
            0xff, 0xff, 0xff, 0xff, 0, 0, 0x12, 8, 8, 0x5c, 0x5c, 0x5b,
        ];
        let format = desc.as_ptr() as usize;
        let values = [0x1122_3344u32, 0x5566_7788];
        let input = [values.as_ptr() as usize, 0, values.as_ptr().add(1) as usize];
        let src = input.as_ptr() as usize;
        set(stub, 96, 2u8);
        set(stub, LENGTH, 1u32);
        set(stub, BUFFER, start + 1);
        assert_eq!(
            super::super::buffer_size(stub, src, format),
            Err(UNSUPPORTED)
        );
        let mut slots = [0u8; 17];
        let stack = slots.as_mut_ptr().add(1) as usize;
        set(stub, 136, stack);
        set(stack, 8, u32::MAX);
        assert_eq!(
            super::super::buffer_size(stub, src, format),
            Err(INVALID_BOUND)
        );
        assert_eq!(read::<u32>(stub, LENGTH), Ok(1));
        set(stack, 8, 3u32);
        super::super::buffer_size(stub, src, format).unwrap();
        assert_eq!(read::<u32>(stub, LENGTH), Ok(28));
        super::super::marshal(stub, src, format).unwrap();
        assert_eq!(
            wire,
            [255, 3, 0x20000, 0, 0x20004, values[0], values[1], u32::MAX]
        );
        assert_eq!(read::<usize>(stub, MAX_COUNT), Ok(3));
        set(stub, BUFFER, start + 1);
        let mut destination = [0usize; 3];
        let mut output = destination.as_mut_ptr() as usize;
        let slot = ptr::addr_of_mut!(output) as usize;
        set(stub, IS_CLIENT, 1u8);
        for bad in [0, 2, 4, u32::MAX] {
            wire[1] = bad;
            assert_eq!(super::super::memory_size(stub, format), Err(INVALID_BOUND));
            assert_eq!(
                super::super::unmarshal(stub, slot, format, false),
                Err(INVALID_BOUND)
            );
            assert_eq!(read::<usize>(stub, MEMORY_LIST), Ok(0));
            assert_eq!(read::<usize>(stub, BUFFER), Ok(start + 1));
            assert_eq!(destination, [0; 3]);
        }
        wire[1] = 3;
        let expected = wire;
        for word in &mut wire[1..7] {
            *word = word.to_be();
        }
        let foreign = wire;
        set(stack, 8, 2u32);
        assert_eq!(
            rpc::ndr::convert::convert_type(stub, format, start + 1, start + 28),
            Err(INVALID_BOUND)
        );
        assert_eq!(wire, foreign);
        set(stack, 8, 3u32);
        assert_eq!(
            rpc::ndr::convert::convert_type(stub, format, start + 1, start + 28),
            Ok(start + 28)
        );
        assert_eq!(wire, expected);
        super::super::unmarshal(stub, slot, format, false).unwrap();
        let [left, null, right] = destination;
        assert_eq!(read::<u32>(left, 0), Ok(values[0]));
        assert_eq!(null, 0);
        assert_eq!(read::<u32>(right, 0), Ok(values[1]));
        super::super::clear(stub, output, format).unwrap();
        assert_eq!(destination, [0; 3]);
        assert_eq!(crate::heap::size(left as _), None);
        assert_eq!(crate::heap::size(right as _), None);
        assert_eq!(read::<u32>(stack, 8), Ok(3));
    }
}

#[test]
fn empty_conformant_pointer_array_has_a_count_and_no_referents() {
    unsafe {
        let mut raw = [0u8; 400];
        let stub = raw.as_mut_ptr() as usize;
        let mut wire = [u32::MAX; 2];
        let start = wire.as_mut_ptr() as usize;
        let mut constant = NUMBERS;
        constant[2] = 0;
        constant[4..8].copy_from_slice(&[0x40, 0, 0, 0]);
        let format = constant.as_ptr() as usize;
        init(stub, start, 4);
        super::super::buffer_size(stub, 0, format).unwrap();
        assert_eq!(read::<u32>(stub, LENGTH), Ok(4));
        super::super::marshal(stub, 0, format).unwrap();
        assert_eq!(wire, [0, u32::MAX]);
        assert_eq!(read::<usize>(stub, BUFFER), Ok(start + 4));
        assert_eq!(
            rpc::ndr::convert::convert_type(stub, format, start, start + 4),
            Ok(start + 4)
        );
        set(stub, BUFFER, start);
        assert_eq!(super::super::memory_size(stub, format), Ok(0));
        set(stub, BUFFER, start);
        let mut value = 123usize;
        let mut address = ptr::addr_of_mut!(value) as usize;
        let slot = ptr::addr_of_mut!(address) as usize;
        super::super::unmarshal(stub, slot, format, false).unwrap();
        assert_eq!(read::<usize>(stub, BUFFER), Ok(start + 4));
        assert_eq!(read::<usize>(stub, MEMORY_LIST), Ok(0));
        assert_eq!(value, 123);
    }
}
