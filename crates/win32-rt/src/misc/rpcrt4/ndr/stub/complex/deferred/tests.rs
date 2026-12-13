//! The first layout matches Wine 12.0-rc2 dlls/rpcrt4/tests/ndr_marshall.c
//! fmtstr_pointer_struct on Win64, Copyright 2006 Huw Davies,
//! LGPL-2.1-or-later. The wire examples are independently
//! packed with four-byte referent IDs and byte-aligned guest records.

use super::super::super::super::super as rpc;
use super::*;

mod arrays;

const RECORD: [u8; 22] = [
    0x1a, 3, 24, 0, 0, 0, 8, 0, // fixed body, pointer list at +14
    8, 0x39, 0x36, 0x36, 0x5c, 0x5b, 0x12, 8, 8, 0x5c, // long
    0x12, 8, 2, 0x5c, // char
];

unsafe fn init(stub: usize, wire: usize, length: usize) {
    set(stub, BUFFER, [wire, wire, wire + length]);
    set(
        stub,
        ALLOC,
        [
            rpc::NdrOleAllocate as *const () as usize,
            rpc::NdrOleFree as *const () as usize,
        ],
    );
}

#[test]
fn pointer_ids_precede_deferred_data_and_server_borrows_live_input() {
    unsafe {
        let mut raw = [0u8; 401];
        let mut wire = [u64::MAX; 4];
        let stub = raw.as_mut_ptr().add(1) as usize;
        let start = wire.as_mut_ptr() as usize;
        init(stub, start, 21);
        set(stub, BUFFER, start + 1);
        set(stub, LENGTH, 1u32);
        let mut input = [0x77u8; 26];
        let scalar = 0xcafe_babeu32;
        let byte = b'a';
        let src = input.as_mut_ptr().add(1) as usize;
        set(src, 0, 0xdead_beefu32);
        set(src, 8, ptr::addr_of!(scalar) as usize);
        set(src, 16, ptr::addr_of!(byte) as usize);
        let fmt = RECORD.as_ptr();
        rpc::NdrComplexStructBufferSize(stub as _, src as _, fmt);
        assert_eq!(read::<u32>(stub, LENGTH), Ok(21));
        assert!(rpc::NdrComplexStructMarshall(stub as _, src as _, fmt).is_null());
        assert_eq!(
            read::<[u32; 5]>(start, 0),
            Ok([255, 0xdead_beef, 0x20000, 0x20004, scalar])
        );
        assert_eq!(read::<[u8; 2]>(start, 20), Ok([byte, 0xff]));
        assert_eq!(read::<usize>(stub, BUFFER), Ok(start + 21));
        assert_eq!(read::<u16>(stub, UNIQUE_COUNT), Ok(2));
        set(stub, BUFFER, start + 1);
        assert_eq!(rpc::NdrComplexStructMemorySize(stub as _, fmt), 24);
        assert_eq!(read::<u32>(stub, MEMORY_SIZE), Ok(29));
        assert_eq!(read::<usize>(stub, BUFFER), Ok(start + 21));

        let mut output = [0xccu8; 26];
        let dst = output.as_mut_ptr().add(1);
        let mut slot = dst;
        set(stub, BUFFER, start + 1);
        set(stub, ALLOC, [0usize; 2]); // borrowed referents need no allocator
        assert!(rpc::NdrComplexStructUnmarshall(stub as _, &mut slot, fmt, 0).is_null());
        assert_eq!(slot, dst);
        assert_eq!(read::<u64>(dst as usize, 0), Ok(0xdead_beef));
        assert_eq!(
            read::<[usize; 2]>(dst as usize, 8),
            Ok([start + 16, start + 20])
        );
        let before = wire;
        rpc::NdrComplexStructFree(stub as _, dst, fmt);
        rpc::NdrClearOutParameters(stub as _, fmt, dst.cast());
        assert_eq!((output[0], output[25]), (0xcc, 0xcc));
        assert_eq!(&output[1..25], &[0; 24]);
        assert_eq!(wire, before);
    }
}

#[test]
fn enclosing_unique_pointer_reserves_its_id_and_undoes_failed_dispatch() {
    unsafe {
        let mut raw = [0u8; 400];
        let mut wire = [u64::MAX; 4];
        let stub = raw.as_mut_ptr() as usize;
        let start = wire.as_mut_ptr() as usize;
        init(stub, start, 20);
        let scalar = 0x1234u32;
        let byte = b'c';
        let input = [
            77usize,
            ptr::addr_of!(scalar) as usize,
            ptr::addr_of!(byte) as usize,
        ];
        let source = input.as_ptr() as usize;
        let mut format = vec![0x12u8, 0, 2, 0];
        format.extend_from_slice(&RECORD);
        let fmt = format.as_ptr() as usize;
        assert_eq!(pointers::marshal(stub, source, fmt), Err(BAD));
        assert_eq!(wire, [u64::MAX; 4]);
        assert_eq!(read::<u16>(stub, UNIQUE_COUNT), Ok(0));
        assert_eq!(read::<usize>(stub, BUFFER), Ok(start));
        set(stub, END, start + 21);
        pointers::marshal(stub, source, fmt).unwrap();
        assert_eq!(
            read::<[u32; 5]>(start, 0),
            Ok([0x20000, 77, 0x20004, 0x20008, scalar])
        );
        assert_eq!(read::<u8>(start, 20), Ok(byte));
        assert_eq!(read::<u16>(stub, UNIQUE_COUNT), Ok(3));

        set(stub, BUFFER, start);
        set(stub, IS_CLIENT, 1u8);
        let mut out = ptr::null_mut();
        assert!(rpc::NdrPointerUnmarshall(stub as _, &mut out, fmt as _, 0).is_null());
        assert_eq!(crate::heap::size(out.cast()), Some(48));
        let [left, right] = read::<[usize; 2]>(out as usize, 8).unwrap();
        assert_eq!(read::<u32>(left, 0), Ok(scalar));
        assert_eq!(read::<u8>(right, 0), Ok(byte));
        assert_eq!(crate::heap::size(left as _), Some(32));
        assert_eq!(crate::heap::size(right as _), Some(32));
        assert_eq!(read::<usize>(stub, MEMORY_LIST), Ok(right + 8));
        assert_eq!(read::<usize>(right + 8, 16), Ok(left + 8));
        assert_eq!(read::<usize>(left + 8, 16), Ok(out as usize + 24));
        // A shallow stack copy does not own the root. Reject it before
        // releasing either child out from under the actual allocation.
        let copy = read::<[usize; 3]>(out as usize, 0).unwrap();
        assert_eq!(
            pointers::free(stub, copy.as_ptr() as usize, fmt),
            Err(INVALID_BUFFER)
        );
        assert_eq!(crate::heap::size(left as _), Some(32));
        assert_eq!(crate::heap::size(right as _), Some(32));
        rpc::NdrPointerFree(stub as _, out, fmt as _);
        for block in [out as usize, left, right] {
            assert_eq!(crate::heap::size(block as _), None);
        }
    }
}

#[test]
fn objects_flat_records_and_widened_integers_own_separate_storage() {
    unsafe {
        let mut raw = [0u8; 400];
        let mut wire = [0u64; 4];
        let stub = raw.as_mut_ptr() as usize;
        let start = wire.as_mut_ptr() as usize;
        init(stub, start, 24);
        set(start, 0, [42u32, 12, 43, 0x8000_0001, 91, 92]);
        let mut fmt = RECORD.to_vec();
        fmt[16] = 0xb8;
        fmt[18..].copy_from_slice(&[0x13, 0, 2, 0]);
        fmt.extend_from_slice(&[0x15, 3, 8, 0, 9, 9, 0x5b]);
        let mut output = [0usize; 3];
        let mut slot = output.as_mut_ptr() as usize;
        unmarshal(
            stub,
            ptr::addr_of_mut!(slot) as usize,
            fmt.as_ptr() as usize,
            false,
        )
        .unwrap();
        assert_eq!(output[0], 42);
        assert_eq!(read::<u64>(output[1], 0), Ok(0xffff_ffff_8000_0001));
        assert_eq!(read::<[u32; 2]>(output[2], 0), Ok([91, 92]));
        let [_, left, right] = output;
        assert_eq!(crate::heap::size(left as _), Some(32));
        assert_eq!(crate::heap::size(right as _), Some(32));
        output[2] = left;
        assert_eq!(clear(stub, slot, fmt.as_ptr() as usize), Err(BAD));
        assert_eq!(crate::heap::size(left as _), Some(32));
        output[2] = right;
        rpc::NdrClearOutParameters(stub as _, fmt.as_ptr(), slot as _);
        assert_eq!(output, [0; 3]);
        assert_eq!(crate::heap::size(left as _), None);
        assert_eq!(crate::heap::size(right as _), None);
    }
}

#[test]
fn valid_existing_client_referents_are_reused_and_bad_layouts_fail_before_writes() {
    unsafe {
        let mut raw = [0u8; 400];
        let mut wire = [0u64; 4];
        let stub = raw.as_mut_ptr() as usize;
        let start = wire.as_mut_ptr() as usize;
        init(stub, start, 17);
        set(stub, IS_CLIENT, 1u8);
        set(start, 0, [42u32, 1, 2, 99]);
        set(start, 16, b'x');
        let mut left = 0u32;
        let mut right = 0u8;
        let mut record = [
            88usize,
            ptr::addr_of_mut!(left) as usize,
            ptr::addr_of_mut!(right) as usize,
        ];
        let initial = record;
        let mut dst = record.as_mut_ptr() as usize;
        let slot = ptr::addr_of_mut!(dst) as usize;
        for (index, value) in [
            (6, 2),
            (14, 0x14),
            (15, 1),
            (18, 0x11),
            (19, 0x10),
            (20, 0x36),
        ] {
            let mut malformed = RECORD;
            malformed[index] = value;
            assert!(complex::unmarshal(
                Form::Struct,
                stub,
                slot,
                malformed.as_ptr() as usize,
                false
            )
            .is_err());
            assert_eq!(record, initial);
            assert_eq!((left, right), (0, 0));
            assert_eq!(read::<usize>(stub, BUFFER), Ok(start));
        }
        let fmt = RECORD.as_ptr() as usize;
        for len in 0..17 {
            set(stub, END, start + len);
            assert_eq!(unmarshal(stub, slot, fmt, false), Err(BAD));
            assert_eq!(record, initial);
            assert_eq!(read::<usize>(stub, MEMORY_LIST), Ok(0));
        }
        set(stub, END, start + 17);
        record[2] = record[1];
        assert_eq!(unmarshal(stub, slot, fmt, false), Err(BAD));
        assert_eq!(record[0], 88);
        assert_eq!((left, right), (0, 0));
        record[2] = initial[2];
        unmarshal(stub, slot, fmt, false).unwrap();
        assert_eq!(record, [42, initial[1], initial[2]]);
        assert_eq!((left, right), (99, b'x'));
    }
}

#[test]
fn unsized_string_fields_pack_counts_and_share_only_server_input() {
    unsafe {
        let mut raw = [0u8; 401];
        let mut wire = [u64::MAX; 7];
        let stub = raw.as_mut_ptr().add(1) as usize;
        let base = wire.as_mut_ptr() as usize;
        init(stub, base, 48);
        let mut format = RECORD;
        format[16] = 0x22;
        format[20] = 0x25;
        let fmt = format.as_ptr() as usize;
        let narrow = b"Ab\0";
        let wide = [0xa5u8, 0x92, 0x21, 0, 0xd8, 0, 0x11, 0, 0];
        let input = [
            42usize,
            narrow.as_ptr() as usize,
            wide.as_ptr().add(1) as usize,
        ];
        let src = input.as_ptr() as usize;
        buffer_size(stub, src, fmt).unwrap();
        assert_eq!(read::<u32>(stub, LENGTH), Ok(48));
        assert_eq!(read::<usize>(stub, MAX_COUNT), Ok(4));
        assert_eq!(read::<[u32; 2]>(stub, OFFSET), Ok([0, 4]));
        marshal(stub, src, fmt).unwrap();
        assert_eq!(
            read::<[u32; 6]>(base, 0),
            Ok([42, 0x20000, 0x20004, 3, 0, 3])
        );
        assert_eq!(read::<[u8; 4]>(base, 24), Ok(*b"Ab\0\0"));
        assert_eq!(read::<[u32; 3]>(base, 28), Ok([4, 0, 4]));
        assert_eq!(&read::<[u8; 8]>(base, 40).unwrap(), &wide[1..]);
        assert_eq!(wire[6], u64::MAX);
        set(stub, BUFFER, base);
        assert_eq!(memory_size(stub, fmt), Ok(24));
        assert_eq!(read::<u32>(stub, MEMORY_SIZE), Ok(35));
        let saved = wire;

        let mut output = [0usize; 3];
        let mut address = output.as_mut_ptr() as usize;
        let slot = ptr::addr_of_mut!(address) as usize;
        for client in [0u8, 1] {
            set(stub, BUFFER, base);
            set(stub, IS_CLIENT, client);
            set(stub, MAX_COUNT, 0usize);
            set(stub, OFFSET, [99u32; 2]);
            unmarshal(stub, slot, fmt, false).unwrap();
            assert_eq!(read::<usize>(stub, BUFFER), Ok(base + 48));
            assert_eq!(read::<usize>(stub, MAX_COUNT), Ok(4));
            assert_eq!(read::<[u32; 2]>(stub, OFFSET), Ok([0, 4]));
            let [number, left, right] = output;
            assert_eq!(number, 42);
            assert_eq!(left == base + 24, client == 0);
            assert_eq!(right == base + 40, client == 0);
            assert_eq!(read::<[u8; 3]>(left, 0), Ok(*narrow));
            assert_eq!(&read::<[u8; 8]>(right, 0).unwrap(), &wide[1..]);
            if client != 0 {
                set(stub, BUFFER, base);
                let before = raw;
                assert_eq!(unmarshal(stub, slot, fmt, false), Err(UNSUPPORTED));
                assert_eq!(raw, before);
                assert_eq!(output, [number, left, right]);
                set(right, 6, 0x5555u16); // cleanup must not scan the old text
            }
            clear(stub, address, fmt).unwrap();
            assert_eq!(output, [0; 3]);
            assert_eq!(wire, saved);
            if client != 0 {
                assert_eq!(crate::heap::size(left as _), None);
                assert_eq!(crate::heap::size(right as _), None);
            }
        }
    }
}

#[test]
fn malformed_deferred_string_does_not_publish_earlier_fields_or_consume_ids() {
    unsafe {
        let mut raw = [0u8; 400];
        let mut wire = [0u32; 8];
        let stub = raw.as_mut_ptr() as usize;
        let base = wire.as_mut_ptr() as usize;
        init(stub, base, 30);
        set(stub, IS_CLIENT, 1u8);
        set(stub, MAX_COUNT, 77usize);
        set(stub, OFFSET, [66u32, 55]);
        let mut format = RECORD;
        format[20] = 0x22;
        let fmt = format.as_ptr() as usize;
        let mut output = [0xabcdusize, 0, 0];
        let mut address = output.as_mut_ptr() as usize;
        let slot = ptr::addr_of_mut!(address) as usize;
        let valid = [33u32, 5, 6, 42, 2, 0, 2, 0x61];
        for (index, bad) in [(4, 3), (5, 1), (6, 0), (7, 0xff61)] {
            wire.copy_from_slice(&valid);
            wire[index] = bad;
            let before = raw;
            assert_eq!(unmarshal(stub, slot, fmt, false), Err(INVALID_BOUND));
            assert_eq!(memory_size(stub, fmt), Err(INVALID_BOUND));
            assert_eq!(raw, before);
            assert_eq!(output, [0xabcd, 0, 0]);
        }
        wire.copy_from_slice(&valid);
        set(stub, END, base + 29);
        assert_eq!(unmarshal(stub, slot, fmt, false), Err(BAD));
        set(stub, END, base + 30);
        let mut sized = format;
        sized[21] = 0x44;
        assert_eq!(
            unmarshal(stub, slot, sized.as_ptr() as usize, false),
            Err(UNSUPPORTED)
        );
        let string = rpc::NdrOleAllocate(3).cast::<u8>();
        assert!(!string.is_null());
        string.write_bytes(b'X', 3);
        let input = [22usize, 0, string as usize];
        let before = raw;
        assert_eq!(
            marshal(stub, input.as_ptr() as usize, fmt),
            Err(INVALID_BOUND)
        );
        assert_eq!(raw, before);
        assert_eq!(wire, valid);
        free(stub, input.as_ptr() as usize, fmt).unwrap();
        assert_eq!(crate::heap::size(string.cast()), None);
    }
}
