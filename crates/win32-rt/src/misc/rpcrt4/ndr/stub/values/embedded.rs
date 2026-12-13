//! Ordinary arrays of embedded records. Every descriptor carries an
//! FC_EMBEDDED_COMPLEX relative offset, including the negative controls.

use super::*;

unsafe fn prepare(stub: usize, wire: usize, bytes: usize) {
    set(stub, BUFFER, [wire, wire, wire + bytes]);
}

#[test]
fn embedded_record_arrays_round_trip_at_odd_addresses_and_use_element_counts() {
    unsafe {
        let mut raw_stub = [0u8; 401];
        let stub = raw_stub.as_mut_ptr().add(1) as usize;
        let input = [
            0xccu8, 8, 7, 6, 5, 4, 3, 2, 1, 10, 11, 12, 13, 14, 15, 16, 17, 0xee,
        ];
        let source = input.as_ptr().add(1) as usize;
        let mut storage = [u64::MAX; 4];
        let wire = storage.as_mut_ptr() as usize;
        // The small fixed array looks forward to a record {long,short,short}.
        let fixed = [
            0x1du8, 3, 16, 0, 0x4c, 0, 4, 0, 0x5c, 0x5b, 0x15, 3, 8, 0, 8, 6, 6, 0x5b,
        ];
        let format = fixed.as_ptr() as usize;
        let layout = Layout::parse(stub, format, FixedArray).unwrap();
        assert_eq!(layout.embedded, Some(format + 10));
        assert_eq!(layout.unit, 8);
        prepare(stub, wire, 20);
        set(stub, BUFFER, wire + 1);
        set(stub, LENGTH, 1u32);
        buffer_size(FixedArray, stub, source, format).unwrap();
        assert_eq!(read::<u32>(stub, LENGTH), Ok(20));
        marshal(FixedArray, stub, source, format).unwrap();
        assert_eq!(read::<[u8; 4]>(wire, 0), Ok([0xff, 0, 0, 0]));
        assert_eq!(read::<[u8; 16]>(wire, 4).unwrap(), input[1..17]);
        assert_eq!(read::<u8>(wire, 20), Ok(0xff));
        set(stub, BUFFER, wire + 1);
        set(stub, MEMORY_SIZE, 3u32);
        assert_eq!(memory_size(FixedArray, stub, format), Ok(16));
        assert_eq!(read::<u32>(stub, MEMORY_SIZE), Ok(19));
        assert_eq!(read::<usize>(stub, BUFFER), Ok(wire + 20));

        // The conformant array looks backward to the same record layout.
        let conformant = [
            0x15u8, 3, 8, 0, 8, 6, 6, 0x5b, 0x1b, 3, 8, 0, 0x40, 0, 2, 0, 0x4c, 0, 0xee, 0xff,
            0x5c, 0x5b,
        ];
        let format = conformant.as_ptr().add(8) as usize;
        prepare(stub, wire, 20);
        marshal(ConformantArray, stub, source, format).unwrap();
        assert_eq!(read::<u32>(wire, 0), Ok(2));
        assert_eq!(read::<usize>(stub, MAX_COUNT), Ok(2));
        let mut output = [0xa5u8; 18];
        let dst = output.as_mut_ptr().add(1) as usize;
        let mut slot = [0xa5u8; 10];
        let slot = slot.as_mut_ptr().add(1) as usize;
        set(slot, 0, dst);
        set(stub, BUFFER, wire);
        unmarshal(ConformantArray, stub, slot, format, false).unwrap();
        assert_eq!(read::<usize>(slot, 0), Ok(dst));
        assert_eq!(output[1..17], input[1..17]);
        assert_eq!((output[0], output[17]), (0xa5, 0xa5));
    }
}

#[test]
fn varying_record_offsets_and_truncated_wires_preserve_surrounding_storage() {
    unsafe {
        let mut raw = [0u8; 400];
        let stub = raw.as_mut_ptr() as usize;
        let mut storage = [0u32; 6];
        let wire = storage.as_mut_ptr() as usize;
        for (kind, format, header) in [
            (
                VaryingArray,
                &[
                    0x1fu8, 3, 24, 0, 3, 0, 8, 0, 0x40, 0, 1, 0, 0x4c, 0, 4, 0, 0x5c, 0x5b, 0x15,
                    3, 8, 0, 8, 8, 0x5b,
                ][..],
                8,
            ),
            (
                ConformantVaryingArray,
                &[
                    0x1c, 3, 8, 0, 0x40, 0, 3, 0, 0x40, 0, 1, 0, 0x4c, 0, 4, 0, 0x5c, 0x5b, 0x1d,
                    3, 8, 0, 9, 0x5b,
                ][..],
                12,
            ),
        ] {
            let fmt = format.as_ptr() as usize;
            set(wire, 0, 3u32);
            set(wire, header - 8, [1u32, 1, 17, 31]);
            let mut output = [0xcccc_ccccu32; 6];
            let mut ptr = output.as_mut_ptr();
            let slot = std::ptr::addr_of_mut!(ptr) as usize;
            prepare(stub, wire, header + 7);
            assert!(unmarshal(kind, stub, slot, fmt, false).is_err());
            assert_eq!(output, [0xcccc_cccc; 6]);
            assert_eq!(read::<usize>(stub, BUFFER), Ok(wire));
            prepare(stub, wire, header + 8);
            unmarshal(kind, stub, slot, fmt, false).unwrap();
            assert_eq!(
                output,
                [0xcccc_cccc, 0xcccc_cccc, 17, 31, 0xcccc_cccc, 0xcccc_cccc]
            );
            assert_eq!(read::<[u32; 2]>(stub, OFFSET), Ok([1, 1]));
            assert_eq!(read::<usize>(stub, BUFFER), Ok(wire + header + 8));
        }
    }
}

#[test]
fn malformed_record_descriptors_are_rejected_before_writing_anything() {
    unsafe {
        let mut raw = [0u8; 400];
        let stub = raw.as_mut_ptr() as usize;
        let mut storage = [u64::MAX; 2];
        let wire = storage.as_mut_ptr() as usize;
        prepare(stub, wire, 16);
        let data = [0u8; 16];
        let source = data.as_ptr() as usize;
        let valid = [
            0x1du8, 3, 16, 0, 0x4c, 0, 4, 0, 0x5c, 0x5b, 0x15, 3, 8, 0, 8, 8, 0x5b,
        ];
        for (index, byte) in [
            (1, 1),     // outer alignment too small
            (2, 15),    // element does not divide array
            (5, 2),     // embedded padding
            (9, 0),     // missing terminator
            (10, 0x16), // pointer-bearing element
            (12, 6),    // element stride not aligned
        ] {
            let mut invalid = valid;
            invalid[index] = byte;
            assert!(marshal(FixedArray, stub, source, invalid.as_ptr() as usize).is_err());
        }
        let cycle = [0x1du8, 3, 8, 0, 0x4c, 0, 0xfa, 0xff, 0x5c, 0x5b];
        assert_eq!(
            marshal(FixedArray, stub, source, cycle.as_ptr() as usize),
            Err(UNSUPPORTED)
        );
        assert_eq!(storage, [u64::MAX; 2]);
        assert_eq!(read::<usize>(stub, BUFFER), Ok(wire));
    }
}
