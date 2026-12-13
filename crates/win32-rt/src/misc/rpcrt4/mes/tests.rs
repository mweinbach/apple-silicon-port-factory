//! MIDL type serialization vectors. Headers follow [MS-RPCE] 2.2.6,
//! pickling info and descriptors use Wine 12.0-rc2 tools/widl output.

use super::super as rpc;
use super::*;
use std::ptr;

const HEADER: u64 = 0xcccc_cccc_0008_1001;
const BIG_HEADER: u64 = 0xcccc_cccc_0008_0001;
const PICKLING: [u32; 8] = [0x3320_5054, 3, 0, 0, 0, 0, 0, 0];
const STRUCT: [u8; 8] = [0x15, 3, 8, 0, 8, 9, 0x5c, 0x5b];

fn descriptor() -> [u8; 152] {
    let mut desc = [0; 152];
    desc[8..16].copy_from_slice(&(rpc::NdrOleAllocate as *const () as usize).to_le_bytes());
    desc[16..24].copy_from_slice(&(rpc::NdrOleFree as *const () as usize).to_le_bytes());
    desc[76..80].copy_from_slice(&0x50002u32.to_le_bytes());
    desc
}

#[test]
fn fixed_stream_mixes_primitives_and_constructed_types_without_repeating_the_header() {
    unsafe {
        let mut metadata = [0u8; 153];
        metadata[1..].copy_from_slice(&descriptor());
        let desc = metadata.as_ptr().add(1);
        let mut pickle = [0u8; 33];
        let info = pickle.as_mut_ptr().add(1);
        info.cast::<[u32; 8]>().write_unaligned(PICKLING);

        let mut wire = [u64::MAX; 10];
        let mut data = wire.as_mut_ptr().cast::<u8>();
        let mut size = [0xa5u8; 6];
        let encoded = size.as_mut_ptr().add(1).cast::<u32>();
        let mut handle = 0;
        assert_eq!(
            rpc::MesEncodeFixedBufferHandleCreate(data, 72, encoded, &mut handle),
            OK
        );

        let source = [0xaa, 1u8, 2, 3, 4, 5, 6, 7, 8, 0xbb];
        let input = source.as_ptr().add(1);
        let format = STRUCT.as_ptr();
        let bytes = [0x1du8, 0, 3, 0, 1, 0x5b];
        assert_eq!(rpc::NdrMesSimpleTypeAlignSize(handle), 16);
        assert_eq!(rpc::NdrMesTypeAlignSize2(handle, info, desc, format, input), 24);
        assert_eq!(size, [0xa5; 6]); // sizing does not advance or write
        for (i, width) in [1, 2, 4, 8].into_iter().enumerate() {
            rpc::NdrMesSimpleTypeEncode(handle, desc, input, width);
            assert_eq!(encoded.read_unaligned(), 16 + (i as u32) * 8);
            assert_eq!(rpc::NdrMesSimpleTypeAlignSize(handle), 8);
        }
        assert_eq!(rpc::NdrMesTypeAlignSize2(handle, info, desc, format, input), 16);
        rpc::NdrMesTypeEncode2(handle, info, desc, format, input);
        assert_eq!(rpc::NdrMesTypeAlignSize(handle, desc, bytes.as_ptr(), input), 16);
        rpc::NdrMesTypeEncode(handle, desc, bytes.as_ptr(), input);
        assert_eq!(encoded.read_unaligned(), 72);
        assert_eq!((size[0], size[5]), (0xa5, 0xa5));
        let full = 0x0807_0605_0403_0201;
        assert_eq!(
            wire,
            [HEADER, 1, 0x0201, 0x0403_0201, full, 8, full, 8, 0x030201, u64::MAX]
        );
        assert_eq!(
            simple_encode(handle, desc as usize, input as usize, 1),
            Err(INVALID_BUFFER)
        );
        assert_eq!(encoded.read_unaligned(), 72);
        assert_eq!(wire[9], u64::MAX);

        assert_eq!(
            rpc::MesBufferHandleReset(handle, 1, DECODE, &mut data, 72, ptr::null_mut()),
            OK
        );
        let mut result = [0xa5u8; 10];
        let output = result.as_mut_ptr().add(1);
        for width in [1, 2, 4, 8] {
            rpc::NdrMesSimpleTypeDecode(handle, output, width);
            assert_eq!(&result[1..=width as usize], &source[1..=width as usize]);
            assert_eq!(result[width as usize + 1], 0xa5);
        }
        result.fill(0xa5);
        rpc::NdrMesTypeDecode2(handle, info, desc, format, output);
        assert_eq!(&result[1..9], &source[1..9]);
        rpc::NdrMesTypeFree2(handle, info, desc, format, output);
        result.fill(0xa5);
        rpc::NdrMesTypeDecode(handle, desc, bytes.as_ptr(), output);
        assert_eq!(result, [0xa5, 1, 2, 3, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5]);
        assert_eq!(simple_decode(handle, output as usize, 4), Err(BAD));
        assert_eq!(rpc::MesHandleFree(handle), OK);
    }
}

#[test]
fn big_endian_primitive_stream_swaps_only_the_active_bytes() {
    unsafe {
        for marker in [0, 0x33] {
            let mut wire = [
                0xcccc_cccc_0008_0001u64 | marker << 8,
                0xffff_ffff_ffff_ff01,
                0xffff_ffff_ffff_0201,
                0xffff_ffff_0403_0201,
                0x0807_0605_0403_0201,
            ];
            let before = wire;
            let mut handle = 0;
            assert_eq!(
                create(fixed(DECODE, wire.as_mut_ptr() as usize, 40, 0), &mut handle),
                OK
            );
            let mut id = [0u8; 20];
            let mut procedure = 0;
            assert_eq!(
                rpc::MesInqProcEncodingId(handle, id.as_mut_ptr(), &mut procedure),
                INVALID_ACTION
            );
            for (width, expected) in [(1, 1), (2, 0x0102), (4, 0x0102_0304), (8, 0x0102_0304_0506_0708u64)] {
                let mut value = 0u64;
                assert_eq!(simple_decode(handle, &mut value as *mut _ as usize, width), Ok(()));
                assert_eq!(value, expected);
            }
            assert_eq!(wire, before);
            assert_eq!(free(handle), OK);
        }
    }
}

#[test]
fn big_endian_records_keep_the_stream_order_across_both_descriptor_versions() {
    unsafe {
        // CommonHeaderLength remains LE. The two ObjectBufferLength fields,
        // count, integral members and array elements follow the marker.
        let mut wire = [
            u64::from_le_bytes([1, 0, 8, 0, 0xcc, 0xcc, 0xcc, 0xcc]),
            u64::from_le_bytes([0x12, 0x34, 1, 2, 3, 4, 5, 6]),
            u64::from_le_bytes([0, 0, 0, 8, 1, 2, 3, 4]),
            u64::from_le_bytes([0x11, 0x22, 0x33, 0x44, 0xde, 0xad, 0xbe, 0xef]),
            u64::from_le_bytes([0, 0, 0, 16, 5, 6, 7, 8]),
            u64::from_le_bytes([0, 0, 0, 3, 1, 2, 0xfe, 0xdc]),
            u64::from_le_bytes([0x7a, 0xbc, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6]),
        ];
        let before = wire;
        let mut handle = 0;
        let metadata = descriptor();
        let desc = metadata.as_ptr();
        let info = PICKLING.as_ptr().cast::<u8>();
        let array = [0x1bu8, 1, 2, 0, 0x40, 0, 3, 0, 6, 0x5b];
        let mut target = [0xa5u8; 10];
        let output = target.as_mut_ptr().add(1);
        assert_eq!(rpc::MesDecodeBufferHandleCreate(wire.as_mut_ptr().cast(), 56, &mut handle), OK);
        rpc::NdrMesSimpleTypeDecode(handle, output, 2);
        assert_eq!(&target[..4], &[0xa5, 0x34, 0x12, 0xa5]);
        rpc::NdrMesTypeDecode2(handle, info, desc, STRUCT.as_ptr(), output);
        assert_eq!(target, [0xa5, 0x44, 0x33, 0x22, 0x11, 0xef, 0xbe, 0xad, 0xde, 0xa5]);
        target.fill(0xa5);
        rpc::NdrMesTypeDecode(handle, desc, array.as_ptr(), output);
        assert_eq!(target, [0xa5, 2, 1, 0xdc, 0xfe, 0xbc, 0x7a, 0xa5, 0xa5, 0xa5]);
        assert_eq!(wire, before);
        assert_eq!(rpc::MesHandleFree(handle), OK);
    }
}

#[test]
fn big_endian_pointee_checks_private_bounds_and_counts_before_publication() {
    unsafe {
        let types = [
            0x17u8, 3, 4, 0, 4, 0, 9, 0x5b, // count followed by a conformant tail
            0x1b, 1, 2, 0, 9, 0, 0xfc, 0xff, 1, 0, 7, 0x5b,
            0x12, 0, 0xea, 0xff, // FC_UP, relative -22 to FC_CSTRUCT
            0x11, 0x10, 0xfa, 0xff, // FC_RP | FC_POINTER_DEREF to FC_UP
        ];
        let base = types.as_ptr() as usize;
        let mut metadata = descriptor();
        metadata[64..72].copy_from_slice(&base.to_le_bytes());
        let desc = metadata.as_ptr() as usize;
        let info = PICKLING.as_ptr() as usize;
        let mut wire = [
            BIG_HEADER,
            0x1800_0000,
            u64::from_le_bytes([0, 2, 0, 0, 0, 0, 0, 3]),
            u64::from_le_bytes([0, 0, 0, 3, 0x12, 0x34, 0x56, 0x78]),
            u64::from_le_bytes([0xab, 0xcd, 1, 2, 3, 4, 5, 6]),
            0x0800_0000,
            0xaaaa_aaaa_0000_0000, // null pointer and four padding bytes
        ];
        let before = wire;
        let mut handle = 0;
        let mut slot = 0usize;
        let object = &mut slot as *mut _ as usize;
        assert_eq!(create(fixed(DECODE, wire.as_mut_ptr() as usize, 56, 0), &mut handle), OK);
        for (size, count, error) in [(16, 3, BAD), (32, 3, BAD), (24, 4, INVALID_BOUND)] {
            wire[1] = u32::to_be(size) as u64;
            wire[3] = 0x7856_3412_0000_0000 | u32::to_be(count) as u64;
            let malformed = wire;
            assert_eq!(decode2(handle, info, desc, base + 20, object), Err(error));
            assert_eq!(wire, malformed);
            assert_eq!(slot, 0);
        }
        wire.copy_from_slice(&before);
        let short = rpc::NdrOleAllocate(8).cast::<u64>();
        assert!(!short.is_null());
        short.write_unaligned(u64::MAX);
        slot = short as usize;
        let mut indirect = object;
        for (format, out) in [(base + 20, object), (base + 24, &mut indirect as *mut _ as usize)] {
            assert_eq!(decode2(handle, info, desc, format, out), Err(INVALID_BUFFER));
            assert_eq!(short.read_unaligned(), u64::MAX);
            assert_eq!((slot, indirect), (short as usize, object));
        }
        rpc::NdrOleFree(short.cast());
        slot = 0;
        assert_eq!(decode2(handle, info, desc, base + 20, object), Ok(()));
        assert_ne!(slot, 0);
        let expected = [3, 0, 0, 0, 0x34, 0x12, 0x78, 0x56, 0xcd, 0xab];
        assert_eq!((slot as *const [u8; 10]).read_unaligned(), expected);
        assert_eq!(free2(handle, info, desc, base + 20, object), Ok(()));
        assert_eq!(crate::heap::size(slot as *mut _), None);
        slot = 1;
        assert_eq!(decode2(handle, info, desc, base + 20, object), Ok(()));
        assert_eq!(slot, 0);
        assert_eq!(wire, before);
        assert_eq!(free(handle), OK);
    }
}

#[test]
fn big_endian_union_and_packed_record_validate_native_storage_and_preserve_gaps() {
    unsafe {
        let union = [
            0x2au8, 0x88, 8, 0, 2, 0, // aligned long discriminator
            7, 0, 0, 0, 6, 0x80, 9, 0, 0, 0, 11, 0x80, 0xff, 0xff,
        ];
        let packed = [0x1au8, 7, 16, 0, 0, 0, 0, 0, 13, 0x39, 0xb8, 0x5b];
        let metadata = descriptor();
        let desc = metadata.as_ptr() as usize;
        let info = PICKLING.as_ptr() as usize;
        let mut wire = [
            BIG_HEADER,
            0x1000_0000,
            u64::from_le_bytes([0, 0, 0, 9, 1, 2, 3, 4]),
            u64::from_le_bytes([1, 2, 3, 4, 5, 6, 7, 8]),
            0x0800_0000,
            u64::from_le_bytes([0x12, 0x34, 0x80, 1, 2, 3, 5, 6]),
        ];
        let before = wire;
        let mut handle = 0;
        let mut target = [0xa5u8; 18];
        let out = target.as_mut_ptr().add(1) as usize;
        let short = rpc::NdrOleAllocate(8).cast::<u64>();
        assert!(!short.is_null());
        short.write_unaligned(u64::MAX);
        assert_eq!(create(fixed(DECODE, wire.as_mut_ptr() as usize, 48, 0), &mut handle), OK);
        wire[2] ^= 1 << 24;
        assert_eq!(decode2(handle, info, desc, union.as_ptr() as usize, out), Err(1733));
        assert_eq!(target, [0xa5; 18]);
        wire[2] = before[2];
        for format in [union.as_ptr() as usize, packed.as_ptr() as usize] {
            assert_eq!(decode2(handle, info, desc, format, short as usize), Err(INVALID_BUFFER));
            assert_eq!(short.read_unaligned(), u64::MAX);
            assert_eq!(decode2(handle, info, desc, format, out), Ok(()));
            assert_eq!((target[0], target[17]), (0xa5, 0xa5));
            assert_eq!(&target[5..9], &[0xa5; 4]);
            if format == union.as_ptr() as usize {
                assert_eq!(&target[1..5], &9u32.to_le_bytes());
                assert_eq!(&target[9..17], &[8, 7, 6, 5, 4, 3, 2, 1]);
            } else {
                assert_eq!(&target[1..5], &0x1234u32.to_le_bytes());
                assert_eq!(&target[9..17], &0xffff_ffff_8001_0203u64.to_le_bytes());
            }
            target.fill(0xa5);
        }
        assert_eq!(wire, before);
        rpc::NdrOleFree(short.cast());
        assert_eq!(free(handle), OK);
    }
}

#[test]
fn pickled_deferred_record_uses_separate_root_and_referent_storage() {
    unsafe {
        let types = [
            0x12u8, 0, 2, 0, // optional FC_UP root
            0x1a, 3, 24, 0, 0, 0, 8, 0, 8, 0x39, 0x36, 0x36, 0x5c, 0x5b,
            0x12, 8, 8, 0x5c, // long *
            0x12, 8, 0x25, 0x5c, // [string] wchar_t *
        ];
        let mut metadata = descriptor();
        let base = types.as_ptr() as usize;
        metadata[64..72].copy_from_slice(&base.to_le_bytes());
        let desc = metadata.as_ptr() as usize;
        let info = PICKLING.as_ptr() as usize;
        let scalar = 0x1122_3344u32;
        let text = [0x20acu16, 0];
        let record = [42usize, ptr::addr_of!(scalar) as usize, text.as_ptr() as usize];
        let source = record.as_ptr() as usize;

        for pointer in [false, true] {
            let (format, input, size) = if pointer {
                (base, ptr::addr_of!(source) as usize, 56)
            } else {
                (base + 4, source, 48)
            };
            let mut wire = [u64::MAX; 8];
            let data = wire.as_mut_ptr() as usize;
            let mut encoded = 0u32;
            let mut handle = 0;
            let count = ptr::addr_of_mut!(encoded) as usize;
            assert_eq!(create(fixed(ENCODE, data, 56, count), &mut handle), OK);
            assert_eq!(align_size2(handle, info, desc, format, input), Ok(size));
            assert_eq!(encode2(handle, info, desc, format, input), Ok(()));
            assert_eq!(encoded as usize, size);
            assert_eq!(wire[0], HEADER);
            assert_eq!(wire[1], size as u64 - 16);
            assert_eq!(wire[size / 8], u64::MAX);
            let pointer_id = 0x20000 + u32::from(pointer) * 4;
            let body = data + 16 + usize::from(pointer) * 4;
            if pointer {
                assert_eq!(read::<u32>(data, 16), Ok(0x20000));
                assert_eq!(read::<u32>(body, 32), Ok(0)); // padding
            }
            let values = [42, pointer_id, pointer_id + 4, scalar, 2, 0, 2, 0x20ac];
            assert_eq!(read::<[u32; 8]>(body, 0), Ok(values));
            assert_eq!(free(handle), OK);

            for foreign in [false, true] {
                if foreign {
                    wire[0] = BIG_HEADER;
                    wire[1] = (size as u32 - 16).to_be() as u64;
                    if pointer {
                        set(data, 16, 0x20000u32.to_be());
                    }
                    for (i, n) in values[..7].iter().enumerate() {
                        set(body, i * 4, n.to_be());
                    }
                    set(body, 28, [0x20acu16.to_be(), 0]);
                }
                let before = wire;
                let mut output = [0u8; 26];
                output[0] = 0xa5;
                output[25] = 0x5a;
                let object = output.as_mut_ptr().add(1) as usize;
                assert_eq!(create(fixed(DECODE, data, size as u32, 0), &mut handle), OK);
                let short = rpc::NdrOleAllocate(16).cast::<[u8; 16]>();
                assert!(!short.is_null());
                short.write_unaligned([0x66; 16]);
                let mut slot = short as usize;
                let small = if pointer { ptr::addr_of_mut!(slot) as usize } else { slot };
                assert_eq!(decode2(handle, info, desc, format, small), Err(INVALID_BUFFER));
                assert_eq!(slot, short as usize);
                assert_eq!(short.read_unaligned(), [0x66; 16]);
                rpc::NdrOleFree(short.cast());

                set(body, 30, u16::MAX);
                let damaged = wire;
                let empty = output;
                assert!(decode2(handle, info, desc, format, object).is_err());
                assert_eq!(wire, damaged);
                assert_eq!(output, empty);
                wire.copy_from_slice(&before);
                if pointer && foreign {
                    // An exact root allocation is sufficient. The two
                    // children contribute to MemorySize separately.
                    let root = rpc::NdrOleAllocate(24).cast::<[usize; 3]>();
                    assert!(!root.is_null());
                    root.write_unaligned([0; 3]);
                    set(object, 0, root as usize);
                }
                assert_eq!(decode2(handle, info, desc, format, object), Ok(()));
                let root = if pointer { read::<usize>(object, 0).unwrap() } else { object };
                let [tag, first, second] = read::<[usize; 3]>(root, 0).unwrap();
                assert_eq!(tag, 42);
                assert_eq!(read::<u32>(first, 0), Ok(scalar));
                assert_eq!(read::<[u16; 2]>(second, 0), Ok(text));
                assert_eq!(free2(handle, info, desc, format, object), Ok(()));
                assert_eq!(crate::heap::size(first as _), None);
                assert_eq!(crate::heap::size(second as _), None);
                if pointer {
                    assert_eq!(crate::heap::size(root as _), None);
                }
                assert_eq!((output[0], output[25]), (0xa5, 0x5a));
                assert_eq!(wire, before);
                assert_eq!(free(handle), OK);
            }
        }
    }
}

#[test]
fn nested_pointer_layouts_and_unknown_foreign_callback_bodies_stay_unsupported() {
    unsafe {
        let types = [
            0x11u8, 0x10, 2, 0, 0x12, 0, 2, 0, // FC_RP | FC_POINTER_DEREF, FC_UP
            0x1a, 7, 8, 0, 0, 0, 4, 0, 0x36, 0x5b, // FC_BOGUS_STRUCT with FC_POINTER
            0x12, 0, 2, 0, 0x12, 8, 8, 0x5c, // [unique] long ** field
        ];
        let base = types.as_ptr() as usize;
        let metadata = descriptor();
        let desc = metadata.as_ptr() as usize;
        let info = PICKLING.as_ptr() as usize;
        let mut target = 0u64;
        let object = &mut target as *mut _ as usize;
        let full = [0x14u8, 8, 8, 0x5c];
        let user = [0xb4u8, 3, 0, 0, 8, 0, 4, 0, 2, 0, 9, 0x5c];
        for (common, length) in [(HEADER, 8), (BIG_HEADER, 0x0800_0000)] {
            let mut wire = [common, length, 0x7856_3412_0000_0200];
            let before = wire;
            let mut handle = 0;
            assert_eq!(create(fixed(DECODE, wire.as_mut_ptr() as usize, 24, 0), &mut handle), OK);
            for format in [base, base + 4, base + 8] {
                assert_eq!(decode2(handle, info, desc, format, object), Err(UNSUPPORTED));
            }
            if common == BIG_HEADER {
                for format in [full.as_ptr() as usize, user.as_ptr() as usize] {
                    assert_eq!(decode2(handle, info, desc, format, object), Err(UNSUPPORTED));
                }
            }
            assert_eq!(target, 0);
            assert_eq!(wire, before);
            assert_eq!(decode2(handle, info, desc, STRUCT.as_ptr() as usize, object), Ok(()));
            assert_eq!(wire, before);
            target = 0;
            assert_eq!(free(handle), OK);
        }
    }
}

#[test]
fn dynamic_replacement_and_decoded_pointer_have_separate_lifetimes() {
    unsafe {
        let metadata = descriptor();
        let desc = metadata.as_ptr();
        let info = PICKLING.as_ptr().cast::<u8>();
        let pointer = [0x12u8, 8, 8, 0x5c]; // FC_UP to FC_LONG
        let format = pointer.as_ptr();
        let mut state = [0x5au8; 14];
        let buffer = state.as_mut_ptr().add(1).cast::<*mut u8>();
        let encoded = state.as_mut_ptr().add(9).cast::<u32>();
        let mut handle = 0;
        assert_eq!(rpc::MesEncodeDynBufferHandleCreate(buffer, encoded, &mut handle), OK);

        let value = 0x1234_5678u32;
        let mut item = [0xccu8; 10];
        let object = item.as_mut_ptr().add(1);
        object.cast::<usize>().write_unaligned(&value as *const _ as usize);
        rpc::NdrMesTypeEncode2(handle, info, desc, format, object);
        let first = buffer.read_unaligned();
        assert_eq!(encoded.read_unaligned(), 24);
        assert_eq!(
            first.cast::<[u64; 3]>().read_unaligned(),
            [HEADER, 8, 0x1234_5678_0002_0000]
        );

        // Do not free a foreign replacement supplied through the output slot.
        buffer.write_unaligned(ptr::null_mut());
        assert_eq!(
            encode2(handle, info as usize, desc as usize, format as usize, object as usize),
            Err(INVALID_BUFFER)
        );
        assert!(crate::heap::size(first.cast()).is_some());
        buffer.write_unaligned(first);
        object.cast::<usize>().write_unaligned(0);
        rpc::NdrMesTypeEncode2(handle, info, desc, format, object);
        let block = buffer.read_unaligned();
        assert_ne!(first, block);
        assert_eq!(crate::heap::size(first.cast()), None);
        assert_eq!(encoded.read_unaligned(), 40);
        assert_eq!((state[0], state[13]), (0x5a, 0x5a));
        assert_eq!(rpc::MesHandleFree(handle), OK);
        assert!(crate::heap::size(block.cast()).is_some());
        assert_eq!(
            block.cast::<[u64; 5]>().read_unaligned(),
            [HEADER, 8, 0x1234_5678_0002_0000, 8, 0]
        );

        assert_eq!(rpc::MesDecodeBufferHandleCreate(block, 40, &mut handle), OK);
        rpc::NdrMesTypeDecode2(handle, info, desc, format, object);
        let allocated = object.cast::<*mut u32>().read_unaligned();
        assert_ne!(allocated, block.add(20).cast::<u32>());
        assert_eq!(allocated.read_unaligned(), value);
        assert_eq!(crate::heap::size(allocated.cast()), Some(32));
        rpc::NdrMesTypeFree2(handle, info, desc, format, object);
        assert_eq!(crate::heap::size(allocated.cast()), None);
        object.cast::<usize>().write_unaligned(0);
        rpc::NdrMesTypeDecode2(handle, info, desc, format, object);
        assert_eq!(object.cast::<usize>().read_unaligned(), 0);
        rpc::NdrMesTypeFree2(handle, info, desc, format, object);
        assert_eq!((item[0], item[9]), (0xcc, 0xcc));
        assert_eq!(rpc::MesHandleFree(handle), OK);
        rpc::NdrOleFree(block.cast());
    }
}

#[test]
fn dynamic_replacement_remembers_the_allocator_after_client_hooks_change() {
    unsafe {
        let allocate = rpc::RpcSsAllocate as *const () as usize;
        let release = rpc::RpcSsFree as *const () as usize;
        let mut metadata = descriptor();
        metadata[8..16].copy_from_slice(&(rpc::NdrRpcSmClientAllocate as *const () as usize).to_le_bytes());
        metadata[16..24].copy_from_slice(&(rpc::NdrRpcSmClientFree as *const () as usize).to_le_bytes());
        let source = 0x1122_3344_5566_7788u64;
        let input = &source as *const u64 as *const u8;
        let mut handle = 0;
        let mut block = ptr::null_mut();
        let mut encoded = 0;
        assert_eq!(rpc::RpcSmEnableAllocate(), OK);
        assert_eq!(
            rpc::MesEncodeDynBufferHandleCreate(&mut block, &mut encoded, &mut handle),
            OK
        );
        rpc::NdrMesSimpleTypeEncode(handle, metadata.as_ptr(), input, 8);
        let first = block;
        assert_eq!(encoded, 16);
        assert_eq!(rpc::ss::check_block(release, first as usize, 16), Ok(()));

        assert_eq!(
            rpc::RpcSmSetClientAllocFree(
                rpc::NdrOleAllocate as *const () as usize,
                rpc::NdrOleFree as *const () as usize,
            ),
            OK
        );
        rpc::NdrMesSimpleTypeEncode(handle, metadata.as_ptr(), input, 4);
        let second = block;
        assert_eq!(encoded, 24);
        // The previous block is marked for release by RpcSmDisableAllocate.
        assert_eq!(rpc::ss::check_block(release, first as usize, 1), Err(INVALID_BUFFER));
        assert_eq!(crate::heap::size(second.cast()), Some(24));

        assert_eq!(rpc::RpcSmSetClientAllocFree(allocate, release), OK);
        rpc::NdrMesSimpleTypeEncode(handle, metadata.as_ptr(), input, 2);
        assert_eq!(encoded, 32);
        assert_eq!(crate::heap::size(second.cast()), None);
        assert_eq!(rpc::MesHandleFree(handle), OK);
        assert_eq!(rpc::ss::check_block(release, block as usize, 32), Ok(()));
        assert_eq!(
            block.cast::<[u64; 4]>().read_unaligned(),
            [HEADER, source, 0x5566_7788, 0x7788]
        );
        rpc::RpcSsFree(block.cast());
        assert_eq!(rpc::ss::check_block(release, block as usize, 1), Err(INVALID_BUFFER));
        assert_eq!(rpc::RpcSmDisableAllocate(), OK);
    }
}

#[test]
fn reset_and_handle_release_leave_each_client_buffer_with_the_caller() {
    unsafe {
        let mut metadata = descriptor();
        metadata[8..16].copy_from_slice(&(rpc::NdrRpcSmClientAllocate as *const () as usize).to_le_bytes());
        metadata[16..24].copy_from_slice(&(rpc::NdrRpcSmClientFree as *const () as usize).to_le_bytes());
        let source = 0x1122_3344_5566_7788u64;
        let input = &source as *const u64 as *const u8;
        let mut handle = 0;
        let mut first = ptr::null_mut();
        let mut second = ptr::null_mut();
        let mut encoded = 0;
        assert_eq!(
            rpc::MesEncodeDynBufferHandleCreate(&mut first, &mut encoded, &mut handle),
            OK
        );
        rpc::NdrMesSimpleTypeEncode(handle, metadata.as_ptr(), input, 8);
        assert_eq!(encoded, 16);
        assert_eq!(
            rpc::MesBufferHandleReset(handle, 2, ENCODE, &mut second, 0, &mut encoded),
            OK
        );
        rpc::NdrMesSimpleTypeEncode(handle, metadata.as_ptr(), input, 4);
        assert_eq!(encoded, 16);
        assert_ne!(first, second);

        assert_eq!(
            rpc::MesBufferHandleReset(handle, 1, DECODE, &mut first, 16, ptr::null_mut()),
            OK
        );
        let mut decoded = 0u64;
        rpc::NdrMesSimpleTypeDecode(handle, (&mut decoded as *mut u64).cast(), 8);
        assert_eq!(decoded, source);
        assert_eq!(rpc::MesHandleFree(handle), OK);
        for (block, value) in [(first, source), (second, source & 0xffff_ffff)] {
            assert_eq!(crate::heap::size(block.cast()), Some(16));
            assert_eq!(block.cast::<[u64; 2]>().read_unaligned(), [HEADER, value]);
            rpc::NdrRpcSmClientFree(block.cast());
            assert_eq!(crate::heap::size(block.cast()), None);
        }
    }
}

#[test]
fn altered_public_fields_cannot_redirect_writes_or_resurrect_released_buffers() {
    unsafe {
        let metadata = descriptor();
        let desc = metadata.as_ptr() as usize;
        let input = 0x1234u16;
        let object = &input as *const _ as usize;
        let mut count = 0u32;
        let size = &mut count as *mut _ as usize;
        let mut wire = [u64::MAX; 4];
        let buffer = wire.as_mut_ptr() as usize;
        let mut handle = 0;
        assert_eq!(create(fixed(ENCODE, buffer, 32, buffer + 20), &mut handle), OK);
        assert_eq!(simple_encode(handle, desc, object, 2), Err(INVALID_BUFFER));
        assert_eq!(wire, [u64::MAX; 4]);

        assert_eq!(reset(handle, fixed(ENCODE, buffer, 32, size)), OK);
        set(handle, 448, usize::MAX);
        set(handle, 472, buffer + 20);
        assert_eq!(simple_encode(handle, desc, object, 2), Ok(()));
        assert_eq!(wire, [HEADER, 0x1234, u64::MAX, u64::MAX]);
        assert_eq!(count, 16);
        assert_eq!(read::<usize>(handle, 448), Ok(buffer + 16));

        let mut output = 0usize;
        let slot = &mut output as *mut _ as usize;
        assert_eq!(reset(handle, dynamic(ENCODE, slot, 0, slot + 2)), OK);
        assert_eq!(simple_encode(handle, desc, object, 2), Err(INVALID_BUFFER));
        assert_eq!(output, 0);
        assert_eq!(reset(handle, dynamic(ENCODE, slot, 0, size)), OK);
        assert_eq!(simple_encode(handle, desc, object, 2), Ok(()));
        let previous = output;
        rpc::NdrOleFree(previous as *mut _);
        assert_eq!(simple_encode(handle, desc, object, 2), Err(INVALID_BUFFER));
        assert_eq!((output, count), (previous, 16));
        assert_eq!(free(handle), OK);
    }
}

#[test]
fn short_heap_allocations_cannot_supply_metadata_or_a_larger_wire_buffer() {
    unsafe {
        let metadata = descriptor();
        let desc = metadata.as_ptr() as usize;
        let short = rpc::NdrOleAllocate(8).cast::<u64>();
        assert!(!short.is_null());
        short.write_unaligned(0x0000_0003_3320_5054); // only the first two pickling fields
        let mut encoded = 0u32;
        let mut handle = 0;
        let size = &mut encoded as *mut _ as usize;
        let mut wire = [u64::MAX; 3];
        let address = short as usize;
        assert_eq!(
            create(fixed(ENCODE, wire.as_mut_ptr() as usize, 24, size), &mut handle),
            OK
        );
        assert_eq!(simple_encode(handle, address, address, 8), Err(BAD));
        assert_eq!(
            encode2(handle, address, desc, STRUCT.as_ptr() as usize, address),
            Err(BAD)
        );
        assert_eq!(wire, [u64::MAX; 3]);
        assert_eq!(reset(handle, fixed(ENCODE, address, 16, size)), OK);
        assert_eq!(simple_encode(handle, desc, address, 8), Err(INVALID_BUFFER));
        assert_eq!(short.read_unaligned(), 0x0000_0003_3320_5054);
        assert_eq!(encoded, 0);
        assert_eq!(free(handle), OK);
        rpc::NdrOleFree(short.cast());
    }
}

#[test]
fn pointer_to_a_counted_record_validates_the_tail_before_allocating() {
    unsafe {
        let layout = [
            0x12u8, 0, 2, 0, // FC_UP, then FC_CSTRUCT with a count at offset zero
            0x17, 3, 4, 0, 4, 0, 9, 0x5b, 0x1b, 1, 2, 0, 9, 0, 0xfc, 0xff, 1, 0, 7, 0x5b, // count at tail - 4
        ];
        let format = layout.as_ptr() as usize;
        let metadata = descriptor();
        let desc = metadata.as_ptr() as usize;
        let info = PICKLING.as_ptr() as usize;
        let source = [3u8, 0, 0, 0, 0x12, 0, 0x34, 0, 0x56, 0];
        let mut slot = source.as_ptr() as usize;
        let object = &mut slot as *mut _ as usize;
        let mut wire = [u64::MAX; 5];
        let buffer = wire.as_mut_ptr() as usize;
        let mut encoded = 0u32;
        let mut handle = 0;
        assert_eq!(
            create(fixed(ENCODE, buffer, 40, &mut encoded as *mut _ as usize), &mut handle),
            OK
        );
        assert_eq!(encode2(handle, info, desc, format, object), Ok(()));
        assert_eq!(encoded, 40);
        assert_eq!(wire, [HEADER, 24, 0x0000_0003_0002_0000, 0x0034_0012_0000_0003, 0x56]);

        assert_eq!(reset(handle, fixed(DECODE, buffer, 40, 0)), OK);
        slot = 0;
        wire[3] += 1;
        assert_eq!(decode2(handle, info, desc, format, object), Err(INVALID_BOUND));
        assert_eq!(slot, 0);
        wire[3] -= 1;
        assert_eq!(decode2(handle, info, desc, format, object), Ok(()));
        assert_ne!(slot, 0);
        assert_eq!((slot as *const [u8; 10]).read_unaligned(), source);
        assert_eq!(wire[3], 0x0034_0012_0000_0003);
        assert_eq!(free2(handle, info, desc, format, object), Ok(()));
        assert_eq!(crate::heap::size(slot as *mut _), None);
        assert_eq!(free(handle), OK);
    }
}

#[test]
fn malformed_headers_and_truncated_bodies_fail_before_output_or_cursor_changes() {
    unsafe {
        let metadata = descriptor();
        let desc = metadata.as_ptr() as usize;
        let info = PICKLING.as_ptr() as usize;
        let format = STRUCT.as_ptr() as usize;
        let mut wire = [HEADER, 8, 0xefcd_ab89_6745_2301u64, 0xdead_beef];
        let mut handle = 0;
        let mut target = [0x6du8; 10];
        let object = target.as_mut_ptr().add(1) as usize;
        assert_eq!(
            create(fixed(DECODE, wire.as_mut_ptr() as usize, 32, 0), &mut handle),
            OK
        );
        for (common, private, expected) in [
            (HEADER + 1, 8, WRONG_ES_VERSION),
            (BIG_HEADER, 8, BAD), // private length has the opposite byte order
            (BIG_HEADER, 0x0700_0000, INVALID_BOUND),
            (HEADER ^ 0x10000, 8, BAD),
            (HEADER, 7, INVALID_BOUND),
            (HEADER, 0, INVALID_BOUND),
            (HEADER, 16, BAD), // one extra aligned word inside the record
            (HEADER, 24, BAD), // declared length exceeds remaining input
            (HEADER, u32::MAX as u64, BAD),
        ] {
            wire[0] = common;
            wire[1] = private;
            assert_eq!(decode2(handle, info, desc, format, object), Err(expected));
            assert_eq!(target, [0x6d; 10]);
        }
        wire[0] = 0xcccc_dddd_0008_1001; // ignore both reserved fillers
        wire[1] = 0x1234_5678_0000_0008;
        assert_eq!(decode2(handle, info, desc, format, object), Ok(()));
        assert_eq!((target[0], target[9]), (0x6d, 0x6d));
        assert_eq!((object as *const u64).read_unaligned(), wire[2]);
        assert_eq!(free(handle), OK);
    }
}

#[test]
fn interpreted_and_legacy_array_correlation_strides_are_distinct() {
    unsafe {
        let robust = [0x1bu8, 1, 2, 0, 0x40, 0, 3, 0, 0, 0, 6, 0x5b];
        let old = [0x1bu8, 1, 2, 0, 0x40, 0, 3, 0, 6, 0x5b];
        let metadata = descriptor();
        let desc = metadata.as_ptr() as usize;
        let info = PICKLING.as_ptr() as usize;
        let data = [1u16, 2, 3];
        let input = data.as_ptr() as usize;
        let mut wire = [u64::MAX; 8];
        let buffer = wire.as_mut_ptr() as usize;
        let mut encoded = 0u32;
        let mut handle = 0;
        assert_eq!(
            create(fixed(ENCODE, buffer, 64, &mut encoded as *mut _ as usize), &mut handle),
            OK
        );
        assert_eq!(align_size2(handle, info, desc, robust.as_ptr() as usize, input), Ok(32));
        assert_eq!(encode2(handle, info, desc, robust.as_ptr() as usize, input), Ok(()));
        assert_eq!(encode(handle, desc, old.as_ptr() as usize, input), Ok(()));
        assert_eq!(encoded, 56);
        assert_eq!(
            wire,
            [
                HEADER,
                16,
                0x0002_0001_0000_0003,
                3,
                16,
                0x0002_0001_0000_0003,
                3,
                u64::MAX
            ]
        );
        assert_eq!(reset(handle, fixed(DECODE, buffer, 56, 0)), OK);
        let mut target = [0u16; 3];
        let out = target.as_mut_ptr() as usize;
        wire[2] += 1;
        assert_eq!(
            decode2(handle, info, desc, robust.as_ptr() as usize, out),
            Err(INVALID_BOUND)
        );
        assert_eq!(target, [0; 3]);
        wire[2] -= 1;
        assert_eq!(decode2(handle, info, desc, robust.as_ptr() as usize, out), Ok(()));
        assert_eq!(target, data);
        target.fill(0);
        assert_eq!(decode(handle, desc, old.as_ptr() as usize, out), Ok(()));
        assert_eq!(target, data);
        assert_eq!(wire[2], wire[5]);
        assert_eq!(free(handle), OK);
    }
}

#[test]
fn strings_and_conformant_records_require_a_declared_destination_capacity() {
    unsafe {
        let metadata = descriptor();
        let desc = metadata.as_ptr() as usize;
        let info = PICKLING.as_ptr() as usize;
        // FC_C_WSTRING with a constant size, then FC_CSTRUCT with three
        // USHORTs, then FC_CVSTRUCT ending in a sized FC_C_CSTRING.
        let wide = [0x25u8, 0x44, 0x40, 0, 4, 0, 0, 0];
        let record = [
            0x17u8, 3, 4, 0, 4, 0, 9, 0x5b, 0x1b, 1, 2, 0, 0x40, 0, 3, 0, 0, 0, 7, 0x5b,
        ];
        let text = [0x19u8, 3, 4, 0, 4, 0, 9, 0x5b, 0x22, 0x44, 0x40, 0, 4, 0, 0, 0];
        let wide_in = [0x41u16, 0x78, 0, 0x7777];
        let record_in = [13u8, 0, 0, 0, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];
        let text_in = [15u8, 0, 0, 0, b'A', 0, 0x55, 0x55];
        let mut handle = 0;
        let mut wire = [u64::MAX; 13];
        let mut encoded = 0u32;
        let buffer = wire.as_mut_ptr() as usize;
        assert_eq!(
            create(fixed(ENCODE, buffer, 96, &mut encoded as *mut _ as usize), &mut handle),
            OK
        );
        for (format, input, size) in [
            (wide.as_ptr(), wide_in.as_ptr() as usize, 40),
            (record.as_ptr(), record_in.as_ptr() as usize, 24),
            (text.as_ptr(), text_in.as_ptr() as usize, 32),
        ] {
            assert_eq!(align_size2(handle, info, desc, format as usize, input), Ok(size));
            assert_eq!(encode2(handle, info, desc, format as usize, input), Ok(()));
        }
        assert_eq!(encoded, 96);
        assert_eq!(
            wire,
            [
                HEADER,
                24,
                4,
                0x0078_0041_0000_0003,
                0,
                16,
                0x0000_000d_0000_0003,
                0x0000_ffee_ddcc_bbaa,
                24,
                0x0000_000f_0000_0004,
                0x0000_0002_0000_0000,
                0x41,
                u64::MAX,
            ]
        );
        assert_eq!(reset(handle, fixed(DECODE, buffer, 96, 0)), OK);
        let mut target = [0xa5u8; 12];
        let object = target.as_mut_ptr().add(1) as usize;
        let no_bound = [0x25u8, 0x5c];
        assert_eq!(
            decode2(handle, info, desc, no_bound.as_ptr() as usize, object),
            Err(UNSUPPORTED)
        );
        wire[2] = 5;
        assert_eq!(
            decode2(handle, info, desc, wide.as_ptr() as usize, object),
            Err(INVALID_BOUND)
        );
        assert_eq!(target, [0xa5; 12]);
        wire[2] = 4;
        assert_eq!(decode2(handle, info, desc, wide.as_ptr() as usize, object), Ok(()));
        assert_eq!(&target[1..7], &[0x41, 0, 0x78, 0, 0, 0]);
        assert_eq!(&target[7..], &[0xa5; 5]);
        assert_eq!(decode2(handle, info, desc, record.as_ptr() as usize, object), Ok(()));
        assert_eq!(&target[1..11], &record_in);
        target.fill(0xa5);
        assert_eq!(decode2(handle, info, desc, text.as_ptr() as usize, object), Ok(()));
        assert_eq!(&target[1..7], &text_in[..6]);
        assert_eq!(target[0], 0xa5);
        assert_eq!(&target[7..], &[0xa5; 5]);
        assert_eq!(wire[2], 4);
        assert_eq!(free(handle), OK);
    }
}

#[test]
fn bad_descriptors_and_wrong_modes_cannot_publish_a_partial_encoding() {
    unsafe {
        let mut metadata = descriptor();
        let desc = metadata.as_mut_ptr() as usize;
        let mut info_data = PICKLING;
        let info = info_data.as_mut_ptr() as usize;
        let format = STRUCT.as_ptr() as usize;
        let data = [0x31u8; 8];
        let input = data.as_ptr() as usize;
        let mut wire = [u64::MAX; 4];
        let buffer = wire.as_mut_ptr() as usize;
        let mut encoded = 0xa5a5_a5a5u32;
        let size = &mut encoded as *mut _ as usize;
        let mut handle = 0;
        assert_eq!(create(fixed(ENCODE, buffer, 31, size), &mut handle), INVALID_BUFFER);
        assert_eq!(create(fixed(ENCODE, buffer, 32, size), &mut handle), OK);
        assert_eq!(decode2(handle, info, desc, format, input), Err(INVALID_ACTION));
        assert_eq!(simple_encode(handle, desc, input, -1), Err(INVALID_ARG));
        assert_eq!(simple_encode(handle, desc, input, 3), Err(INVALID_ARG));
        assert_eq!(encode2(handle, 0, desc, format, input), Err(BAD));
        assert_eq!(encode2(handle, info, usize::MAX - 1, format, input), Err(BAD));
        assert_eq!(encode2(handle, info, desc, 0, input), Err(BAD));
        assert_eq!(encode2(handle, info, desc, format, 0), Err(BAD));
        assert_eq!(
            encode2(handle, info, desc, [0x16u8].as_ptr() as usize, input),
            Err(UNSUPPORTED)
        );
        info_data[0] = 0;
        assert_eq!(encode2(handle, info, desc, format, input), Err(WRONG_STUB_VERSION));
        info_data[0] = PICKLING[0];
        info_data[1] = 0x80;
        assert_eq!(encode2(handle, info, desc, format, input), Err(UNSUPPORTED));
        info_data[1] = 3;
        metadata[76..80].copy_from_slice(&0x60001u32.to_le_bytes());
        assert_eq!(encode2(handle, info, desc, format, input), Err(WRONG_STUB_VERSION));
        metadata[76..80].copy_from_slice(&0x50002u32.to_le_bytes());

        // An out-of-range enum fails in the marshaller after sizing.
        let complex = [0x1au8, 3, 4, 0, 0, 0, 0, 0, 0x0d, 0x5b];
        assert_eq!(encode2(handle, info, desc, complex.as_ptr() as usize, input), Err(1781));
        assert_eq!(reset(handle, fixed(ENCODE, buffer, 32, usize::MAX - 1)), OK);
        assert_eq!(simple_encode(handle, desc, input, 1), Err(BAD));
        assert_eq!(reset(handle, fixed(ENCODE_NDR64, buffer & !15, 32, size)), OK);
        assert_eq!(encode2(handle, info, desc, format, input), Err(UNSUPPORTED));
        assert_eq!(free(handle), OK);
        assert_eq!(encode2(handle, info, desc, format, input), Err(INVALID_ARG));
        assert_eq!(info_data, PICKLING);
        assert_eq!(encoded, 0xa5a5_a5a5);
        assert_eq!(wire, [u64::MAX; 4]);
    }
}

#[test]
fn incremental_reset_keeps_callbacks_and_same_handle_reentry_fails_without_locking() {
    unsafe {
        let mut handle = 0;
        let invalid = usize::MAX;
        assert_eq!(create(incremental(ENCODE, 42, invalid, invalid, 0), &mut handle), OK);
        assert_eq!(reset_incremental(handle, DECODE, 0, 0, 0, 0), INVALID_ARG);
        assert_eq!(reset_incremental(handle, DECODE, 0, 0, 0, invalid), OK);
        let mut output = 0x77u8;
        assert_eq!(simple_decode(handle, &mut output as *mut _ as usize, 1), Err(BAD));
        assert_eq!(output, 0x77);
        assert_eq!(reset_incremental(handle, ENCODE, 0, 0, 0, 0), OK);
        assert_eq!(
            with_handle(handle, ENCODE, |stream| {
                assert_eq!(stream.message.user, 42);
                assert_eq!(stream.message.alloc, invalid);
                assert_eq!(stream.message.read, invalid);
                assert_eq!(simple_align_size(handle), Err(IN_PROGRESS));
                assert_eq!(free(handle), IN_PROGRESS);
                assert_eq!(reset_incremental(handle, DECODE, 0, 0, 0, 0), IN_PROGRESS);
                Ok(())
            }),
            Ok(())
        );
        let metadata = descriptor();
        assert_eq!(
            simple_encode(handle, metadata.as_ptr() as usize, &output as *const _ as usize, 1),
            Err(BAD)
        );
        assert_eq!(free(handle), OK);
    }
}

// The common procedure headers and old parameter descriptions follow
// pinned WIDL x86_64 -Oi and -Os output. A procedure's final variadic
// argument points at the eight-byte slots, including any handle slot.
const PROC_TYPES: [u8; 44] = [
    0, 0, 0x11, 8, 8, 0x5c, // long *
    0x15, 3, 8, 0, 8, 8, 0x5c, 0x5b, 0x11, 0, 0xf6, 0xff, // Pair *
    0x11, 8, 6, 0x5c, 0x11, 8, 7, 0x5c, // short * and unsigned short *
    0x11, 12, 8, 0x5c, 0x11, 12, 9, 0x5c, // [out] long * and unsigned long *
    0x1d, 1, 8, 0, 5, 0x5b, 0x11, 8, 12, 0x5c, // wchar_t[4] and double *
];
const PROC_PAIR: [u8; 26] = [
    0x32, 0x48, 0, 0, 0, 0, 0, 0, 32, 0, 0x50, 1, 2, 0, 0x50, 1, 14, 0, 0x50, 1, 18, 0, 0x50, 1,
    22, 0,
];
const PROC_SCALAR: [u8; 22] = [
    0x32, 0x48, 0, 0, 0, 0, 1, 0, 32, 0, 0x4e, 8, 0x51, 1, 26, 0, 0x4e, 8, 0x51, 1, 30, 0,
];

fn procedure_metadata(interface: &mut [u8; 96]) -> [u8; 152] {
    let mut desc = descriptor();
    interface[..4].copy_from_slice(&96u32.to_le_bytes());
    interface[4..24].copy_from_slice(&[
        0xb6, 0x87, 0x60, 0x6b, 0x73, 0x9b, 0x95, 0x49, 0xbc, 0xeb, 0x85, 0x8b, 0x97, 0x8c, 0x4f,
        0x77, 1, 0, 3, 0,
    ]);
    interface[24..44].copy_from_slice(&rpc::ndr::convert::NDR32);
    desc[..8].copy_from_slice(&(interface.as_ptr() as usize).to_le_bytes());
    desc[64..72].copy_from_slice(&(PROC_TYPES.as_ptr() as usize).to_le_bytes());
    desc
}

#[test]
fn procedures_preserve_record_identity_and_in_out_directions_across_a_stream() {
    unsafe {
        let mut client = [0u8; 96];
        let metadata = procedure_metadata(&mut client);
        let desc = metadata.as_ptr() as usize;
        let mut id = [0u8; 20];
        let mut number = u32::MAX;
        let ip = id.as_mut_ptr() as usize;
        let np = ptr::addr_of_mut!(number) as usize;
        let pair = PROC_PAIR.as_ptr() as usize;
        let scalar = PROC_SCALAR.as_ptr() as usize;
        let mut record = [0xcau8; 18];
        let data = record.as_mut_ptr().add(1) as usize;
        let expected: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let mut slots = [0u8; 34];
        let stack = slots.as_mut_ptr().add(1) as usize;

        for dynamic_buffer in [false, true] {
            let mut wire = [u64::MAX; 18];
            let mut base = wire.as_mut_ptr() as usize;
            let mut encoded = 0u32;
            let mut h = 0;
            let output = ptr::addr_of_mut!(base) as usize;
            let size = ptr::addr_of_mut!(encoded) as usize;
            let setup = if dynamic_buffer {
                base = 0;
                dynamic(ENCODE, output, 0, size)
            } else {
                fixed(ENCODE, base, 136, size)
            };
            assert_eq!(create(setup, &mut h), OK);
            let invoke = |format| {
                let args = [h, desc, format, stack];
                procedure::invoke(args.as_ptr() as usize)
            };
            assert_eq!(procedure_id(h, ip, np), INVALID_ACTION);
            set(data, 0, expected);
            set(stack, 0, [data, data + 4, data + 12, data + 14]);
            assert_eq!(invoke(pair), Ok(()));
            assert_eq!(encoded, 72);
            assert_eq!(procedure_id(h, ip, np), OK);
            assert_eq!((&id[..], number), (&client[4..24], 0));
            assert_eq!(read::<u32>(base, 0), Ok(0xcccc_0101));
            assert_eq!(read::<[u8; 20]>(base, 4), Ok(rpc::ndr::convert::NDR32));
            assert_eq!(read::<[u8; 20]>(base, 24), Ok(id));
            assert_eq!(read::<[u32; 3]>(base, 44), Ok([0, 1, 16]));
            assert_eq!(read::<[u8; 16]>(base, 56), Ok(expected));
            assert_eq!(simple_align_size(h), Err(INVALID_ACTION));
            set(stack, 0, [0xaaaa_bbbb_1122_3344usize, 0, 0x5566_7788, 0]);
            assert_eq!(invoke(scalar), Ok(()));
            assert_eq!(encoded, 136);
            assert_eq!(procedure_id(h, ip, np), OK);
            assert_eq!(number, 1);
            assert_eq!(read::<[u32; 3]>(base, 72 + 44), Ok([1, 1, 8]));
            assert_eq!(read::<u64>(base, 72 + 56), Ok(0x5566_7788_1122_3344));
            assert_eq!(wire[17], u64::MAX);
            let snapshot = read::<[u8; 136]>(base, 0).unwrap();
            let setup = if dynamic_buffer {
                dynamic(DECODE, output, encoded, 0)
            } else {
                fixed(DECODE, base, encoded, 0)
            };
            assert_eq!(reset(h, setup), OK);
            assert_eq!(procedure_id(h, ip, np), OK);
            assert_eq!(number, 0);
            set(data, 0, [0u8; 16]);
            set(stack, 0, [0usize, data, 0, data + 4]);
            assert_eq!(invoke(scalar), Err(BAD)); // wrong pending procedure
            assert_eq!(procedure_id(h, ip, np), OK);
            assert_eq!(number, 0);
            set(stack, 0, [data, data + 4, data + 12, base + 72]);
            assert_eq!(invoke(pair), Err(INVALID_BUFFER)); // overwrites the next header
            assert_eq!(&record[1..17], &[0u8; 16]);
            set(stack, 0, [data, data + 4, data + 12, data + 14]);
            assert_eq!(invoke(pair), Ok(()));
            assert_eq!(&record[1..17], &expected);
            assert_eq!(procedure_id(h, ip, np), OK);
            assert_eq!(number, 1);
            set(stack, 0, [0usize, data, 0, data + 4]);
            assert_eq!(invoke(scalar), Ok(()));
            assert_eq!(read::<u64>(data, 0), Ok(0x5566_7788_1122_3344));
            assert_eq!(&record[9..17], &expected[8..]);
            assert_eq!((record[0], record[17]), (0xca, 0xca));
            assert_eq!(read::<[u8; 136]>(base, 0), Ok(snapshot));
            assert_eq!(free(h), OK);
            if dynamic_buffer {
                rpc::NdrOleFree(base as _);
            }
        }
    }
}

#[test]
fn procedure_explicit_handle_and_fixed_array_validate_before_any_output() {
    unsafe {
        let mut client = [0u8; 96];
        let mut metadata = procedure_metadata(&mut client);
        let desc = metadata.as_mut_ptr() as usize;
        let mut proc = [
            0u8, 0x40, 7, 0, 16, 0, 0x32, 0, 0, 0, // explicit primitive handle
            0x4e, 0x0f, 0x50, 1, 34, 0, // handle followed by wchar_t[4]
        ];
        let format = proc.as_mut_ptr() as usize;
        let mut value = 0xabcd_1234_5678_90efu64;
        let data = ptr::addr_of_mut!(value) as usize;
        let mut wire = [u64::MAX; 9];
        let start = wire.as_mut_ptr() as usize;
        let mut count = u32::MAX;
        let out = ptr::addr_of_mut!(count) as usize;
        let mut h = 0;
        assert_eq!(create(fixed(ENCODE, start, 56, out), &mut h), OK);
        let mut args = [h, data];
        let stack = args.as_mut_ptr() as usize;
        let slots = [h, desc, format, stack];
        let invoke = || procedure::invoke(slots.as_ptr() as usize);
        assert_eq!(invoke(), Err(INVALID_BUFFER));
        assert_eq!(reset(h, fixed(ENCODE, start, 64, out)), OK);
        args[0] = 0;
        assert_eq!(invoke(), Err(BAD));
        args[0] = h;
        args[1] = 0;
        assert_eq!(invoke(), Err(1780));
        args[1] = data;
        for (i, invalid, code) in [
            (0, 0x31, UNSUPPORTED),
            (1, 0x44, UNSUPPORTED),
            (4, 15, INVALID_BOUND),
            (6, 0x31, UNSUPPORTED),
            (7, 1, UNSUPPORTED),
            (11, 8, BAD),
            (13, 2, UNSUPPORTED),
        ] {
            let old = proc[i];
            proc[i] = invalid;
            assert_eq!(invoke(), Err(code));
            proc[i] = old;
        }
        set(desc, 76, 0x50003u32);
        assert_eq!(invoke(), Err(WRONG_STUB_VERSION));
        set(desc, 76, 0x50002u32);
        client[24] ^= 0x80;
        assert_eq!(invoke(), Err(1730));
        client[24] ^= 0x80;
        assert_eq!(wire, [u64::MAX; 9]);
        assert_eq!(count, u32::MAX);
        assert_eq!(invoke(), Ok(()));
        assert_eq!(wire[7], value);
        assert_eq!(count, 64);
        let before = wire;
        assert_eq!(reset(h, fixed(DECODE, start, 64, 0)), OK);
        value = 0;
        for (position, bad, code) in [
            (24, 0x1234u32, BAD),
            (44, 8, BAD),
            (48, 2, UNSUPPORTED),
            (52, 4, INVALID_BOUND),
            (52, 16, INVALID_BUFFER),
        ] {
            set(start, position, bad);
            assert_eq!(invoke(), Err(code));
            assert_eq!(value, 0);
            wire.copy_from_slice(&before);
        }
        args[1] = h;
        assert_eq!(invoke(), Err(INVALID_BUFFER));
        args[1] = data;
        assert_eq!(invoke(), Ok(()));
        assert_eq!(value, before[7]);
        assert_eq!(args, [h, data]);
        assert_eq!(client[24], 4);
        assert_eq!(wire, before);
        assert_eq!(free(h), OK);
    }
}

#[test]
fn procedure_inquiry_peeks_ndr32_identity_and_rejects_type_streams() {
    unsafe {
        let mut wire = [0u64; 8];
        let data = wire.as_mut_ptr().cast::<u8>();
        let mut slots = [0xa5u8; 26];
        let interface = slots.as_mut_ptr().add(1) as usize;
        let proc = slots.as_mut_ptr().add(21) as usize;
        let mut handle = 0;
        assert_eq!(create(fixed(DECODE, data as usize, 64, 0), &mut handle), OK);
        wire[0] = HEADER;
        wire[1] = 0xdead_beef;
        assert_eq!(procedure_id(handle, interface, proc), INVALID_ACTION);
        assert_eq!(slots, [0xa5; 26]);
        let mut result = 0u32;
        assert_eq!(simple_decode(handle, &mut result as *mut _ as usize, 4), Ok(()));
        assert_eq!(result, 0xdead_beef);
        assert_eq!(reset(handle, fixed(DECODE, data as usize, 64, 0)), OK);
        wire[0] = 0xcccc_0102;
        assert_eq!(procedure_id(handle, interface, proc), WRONG_ES_VERSION);
        wire[0] = 0xcccc_0101;
        assert_eq!(procedure_id(handle, interface, proc), 1730);
        assert_eq!(wire[0], 0xcccc_0101);
        let syntax = [
            4u8, 0x5d, 0x88, 0x8a, 0xeb, 0x1c, 0xc9, 0x11, 0x9f, 0xe8, 8, 0, 0x2b, 0x10, 0x48, 0x60, 2, 0, 0, 0,
        ];
        let id = [0x01u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 3, 0, 4, 0];
        data.add(4).cast::<[u8; 20]>().write_unaligned(syntax);
        data.add(24).cast::<[u8; 20]>().write_unaligned(id);
        data.add(44).cast::<[u32; 3]>().write_unaligned([37, 1, 16]);
        assert_eq!(procedure_id(handle, interface, proc), INVALID_BUFFER);
        data.add(52).cast::<u32>().write_unaligned(8);
        assert_eq!(procedure_id(handle, interface, usize::MAX), INVALID_ARG);
        assert_eq!(procedure_id(handle, 0, proc), INVALID_ARG);
        assert_eq!(slots, [0xa5; 26]);
        for _ in 0..2 {
            slots.fill(0xa5);
            assert_eq!(procedure_id(handle, interface, proc), OK);
            assert_eq!(&slots[1..21], &id);
            assert_eq!((proc as *const u32).read_unaligned(), 37);
            assert_eq!(read::<u32>(handle, std::mem::offset_of!(Message, byte_count)), Ok(8));
            assert_eq!((slots[0], slots[25]), (0xa5, 0xa5));
        }
        assert_eq!(
            simple_decode(handle, &mut result as *mut _ as usize, 4),
            Err(INVALID_ACTION)
        );
        assert_eq!(free(handle), OK);
        assert_eq!(procedure_id(handle, interface, proc), INVALID_ARG);
    }
}

#[test]
fn full_pointer_strings_use_object_local_tables_and_validate_before_allocating() {
    unsafe {
        let metadata = descriptor();
        let desc = metadata.as_ptr() as usize;
        let info = PICKLING.as_ptr() as usize;
        let bytes = [0x14u8, 0, 2, 0, 0x22, 0x5c]; // FC_FP to FC_C_CSTRING
        let format = bytes.as_ptr() as usize;
        let source = b"abc\0";
        let mut slot = source.as_ptr() as usize;
        let object = &mut slot as *mut _ as usize;
        let mut wire = [u64::MAX; 9];
        let buffer = wire.as_mut_ptr() as usize;
        let mut encoded = 0u32;
        let mut handle = 0;
        assert_eq!(
            create(fixed(ENCODE, buffer, 72, &mut encoded as *mut _ as usize), &mut handle),
            OK
        );
        assert_eq!(align_size2(handle, info, desc, format, object), Ok(40));
        for _ in 0..2 {
            assert_eq!(encode2(handle, info, desc, format, object), Ok(()));
        }
        assert_eq!(encoded, 72);
        assert_eq!(
            &wire[..5],
            &[HEADER, 24, 0x0000_0004_0000_0001, 0x0000_0004_0000_0000, 0x0063_6261]
        );
        assert_eq!(&wire[1..5], &wire[5..9]);

        slot = 0;
        assert_eq!(reset(handle, fixed(DECODE, buffer, 72, 0)), OK);
        wire[4] |= 0xff00_0000;
        assert_eq!(decode2(handle, info, desc, format, object), Err(INVALID_BOUND));
        assert_eq!(slot, 0);
        wire[4] = wire[8];
        for _ in 0..2 {
            assert_eq!(decode2(handle, info, desc, format, object), Ok(()));
            assert_ne!(slot, 0);
            assert!(crate::heap::size(slot as *mut _).is_some());
            assert_eq!((slot as *const [u8; 4]).read_unaligned(), *source);
            assert_eq!(free2(handle, info, desc, format, object), Ok(()));
            assert_eq!(crate::heap::size(slot as *mut _), None);
            slot = 0;
        }
        assert_eq!(slot, 0);
        assert_eq!(&wire[1..5], &wire[5..9]);
        assert_eq!(free(handle), OK);
    }
}

#[test]
fn user_marshal_bstr_validates_bounds_before_replacing_the_destination() {
    use crate::misc::oleaut32 as ole;

    unsafe {
        let callbacks = [
            ole::BSTR_UserSize as *const () as usize,
            ole::BSTR_UserMarshal as *const () as usize,
            ole::BSTR_UserUnmarshal as *const () as usize,
            ole::BSTR_UserFree as *const () as usize,
        ];
        let mut metadata = descriptor();
        metadata[104..112].copy_from_slice(&(callbacks.as_ptr() as usize).to_le_bytes());
        let desc = metadata.as_ptr() as usize;
        let info = PICKLING.as_ptr() as usize;
        let bstr = [0xb4u8, 0x83, 0, 0, 8, 0, 0, 0, 0, 0];
        let format = bstr.as_ptr() as usize;
        let input = [0x41u16, 0, 0x03a9];
        let source = ole::SysAllocStringLen(input.as_ptr(), 3);
        let mut value = source;
        let object = &mut value as *mut _ as usize;
        let mut wire = [u64::MAX; 11];
        let buffer = wire.as_mut_ptr() as usize;
        let mut encoded = 0u32;
        let mut handle = 0;
        assert!(!source.is_null());
        assert_eq!(
            create(fixed(ENCODE, buffer, 80, &mut encoded as *mut _ as usize), &mut handle),
            OK
        );
        assert_eq!(align_size2(handle, info, desc, format, object), Ok(48));
        assert_eq!(encode2(handle, info, desc, format, object), Ok(()));
        value = ptr::null_mut();
        assert_eq!(encode2(handle, info, desc, format, object), Ok(()));
        assert_eq!(encoded, 80);
        assert!(value.is_null());
        assert_eq!(
            wire,
            [
                HEADER,
                32,
                0x7265_7355,
                0x0000_0006_0000_0003,
                0x0000_0041_0000_0003,
                0x03a9,
                24,
                0x7265_7355,
                0xffff_ffff_0000_0000,
                0,
                u64::MAX,
            ]
        );

        assert_eq!(reset(handle, fixed(DECODE, buffer, 80, 0)), OK);
        let previous = ole::SysAllocStringLen(input.as_ptr(), 1);
        assert!(!previous.is_null());
        value = previous;
        wire[1] = 24; // BSTR data extends into the following record.
        assert_eq!(decode2(handle, info, desc, format, object), Err(BAD));
        assert_eq!(value, previous);
        wire[1] = 32;
        wire[4] ^= 1; // Mismatched element counts.
        assert_eq!(decode2(handle, info, desc, format, object), Err(BAD));
        assert_eq!(value, previous);
        wire[4] ^= 1;
        assert_eq!(decode2(handle, info, desc, format, object), Ok(()));
        assert_ne!(value, source);
        assert_eq!(wire[4], 0x0000_0041_0000_0003);
        assert_eq!(ole::SysStringByteLen(value), 6);
        assert_eq!(value.cast::<[u16; 3]>().read_unaligned(), input);
        assert_eq!(free2(handle, info, desc, format, object), Ok(()));
        assert!(value.is_null());
        assert_eq!(decode2(handle, info, desc, format, object), Ok(()));
        assert!(value.is_null());
        assert_eq!(free(handle), OK);
        ole::SysFreeString(source);
    }
}

#[test]
fn conversion_records_use_the_wire_size_and_reject_missing_routines() {
    unsafe {
        let metadata = descriptor();
        let desc = metadata.as_ptr() as usize;
        let info = PICKLING.as_ptr() as usize;
        let mut value = 0x1234_5678_abcd_ef01u64;
        let object = &mut value as *mut _ as usize;
        let mut wire = [u64::MAX; 3];
        let buffer = wire.as_mut_ptr() as usize;
        let mut encoded = 0u32;
        let mut handle = 0;
        let size = &mut encoded as *mut _ as usize;
        assert_eq!(create(fixed(ENCODE, buffer, 24, size), &mut handle), OK);
        for code in [0x2du8, 0x2e] {
            // Win64 presented object is eight bytes, transmitted FC_ULONG is four.
            let layout = [code, 3, 0, 0, 8, 0, 4, 0, 2, 0, 9, 0x5c];
            let format = layout.as_ptr() as usize;
            assert_eq!(align_size2(handle, info, desc, format, object), Ok(24));
            assert_eq!(encode2(handle, info, desc, format, object), Err(BAD));
            assert_eq!(encoded, 0);
            assert_eq!(wire, [u64::MAX; 3]);
            wire = [HEADER, 8, 0xabcd_ef01];
            assert_eq!(reset(handle, fixed(DECODE, buffer, 24, 0)), OK);
            assert_eq!(decode2(handle, info, desc, format, object), Err(BAD));
            assert_eq!(value, 0x1234_5678_abcd_ef01);
            assert_eq!(free2(handle, info, desc, format, object), Err(BAD));
            assert_eq!(reset(handle, fixed(ENCODE, buffer, 24, size)), OK);
            wire.fill(u64::MAX);
        }
        assert_eq!(free(handle), OK);
    }
}

#[test]
fn mes_win64_abi_and_builtin_registrations() {
    type Input = *const u8;
    type Output = *mut u8;
    macro_rules! check {
        ($name:ident, $ty:ty) => {{
            let entry: $ty = rpc::$name;
            assert_eq!(
                crate::lookup("rpcrt4.dll", stringify!($name)),
                Some(entry as *const ()),
                "wrong binding for {}",
                stringify!($name)
            );
        }};
    }

    check!(
        MesInqProcEncodingId,
        unsafe extern "win64" fn(usize, Output, *mut u32) -> i32
    );
    check!(NdrMesSimpleTypeAlignSize, unsafe extern "win64" fn(usize) -> usize);
    check!(
        NdrMesSimpleTypeEncode,
        unsafe extern "win64" fn(usize, Input, Input, i16)
    );
    check!(NdrMesSimpleTypeDecode, unsafe extern "win64" fn(usize, Output, i16));
    check!(
        NdrMesTypeAlignSize,
        unsafe extern "win64" fn(usize, Input, Input, Input) -> usize
    );
    check!(NdrMesTypeEncode, unsafe extern "win64" fn(usize, Input, Input, Input));
    check!(NdrMesTypeDecode, unsafe extern "win64" fn(usize, Input, Input, Output));
    check!(
        NdrMesTypeAlignSize2,
        unsafe extern "win64" fn(usize, Input, Input, Input, Input) -> usize
    );
    check!(
        NdrMesTypeEncode2,
        unsafe extern "win64" fn(usize, Input, Input, Input, Input)
    );
    check!(
        NdrMesTypeDecode2,
        unsafe extern "win64" fn(usize, Input, Input, Input, Output)
    );
    check!(
        NdrMesTypeFree2,
        unsafe extern "win64" fn(usize, Input, Input, Input, Output)
    );
    #[cfg(target_arch = "x86_64")]
    type ProcEntry = unsafe extern "win64" fn();
    #[cfg(not(target_arch = "x86_64"))]
    type ProcEntry = unsafe extern "win64" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64);
    check!(NdrMesProcEncodeDecode, ProcEntry);
    unsafe {
        let mut client = [0u8; 96];
        let metadata = procedure_metadata(&mut client);
        let format = [0x32u8, 0x40, 3, 0, 8, 0, 0x50, 1, 40, 0];
        let value = 0x7ff8_abcd_1234_5678u64;
        let stack = [ptr::addr_of!(value) as u64];
        let mut wire = [0u64; 8];
        let mut count = 0;
        let mut handle = 0;
        assert_eq!(rpc::MesEncodeFixedBufferHandleCreate(wire.as_mut_ptr().cast(), 64, &mut count, &mut handle), OK);
        let (a, b, c, d) = (handle as u64, metadata.as_ptr() as u64, format.as_ptr() as u64, stack.as_ptr() as u64);
        #[cfg(not(target_arch = "x86_64"))]
        rpc::NdrMesProcEncodeDecode(a, b, c, d, 0, 0, 0, 0, 0, 0, 0, 0);
        #[cfg(target_arch = "x86_64")]
        {
            let call: unsafe extern "win64" fn(u64, u64, u64, u64) =
                std::mem::transmute(rpc::NdrMesProcEncodeDecode as *const ());
            call(a, b, c, d);
        }
        assert_eq!((count, wire[7]), (64, value));
        assert_eq!(rpc::MesHandleFree(handle), OK);
    }
}

#[test]
fn oi2_serialization_marshals_reference_inputs_and_returns_a_64_bit_result() {
    unsafe {
        // [in] hyper and hyper return. The return value is a local slot,
        // never an extra Win64 argument or a destination supplied on the wire.
        let mut client = [0u8; 96];
        let desc = procedure_metadata(&mut client);
        let mut format = [
            0x32u8, 0x40, 13, 0, 16, 0, 8, 0, 8, 0, 4, 2, 0x48, 0, 0, 0, 11, 0, 0x70, 0, 8, 0, 11,
            0,
        ];
        let mut wire = [u64::MAX; 10];
        let mut size = 0u32;
        let mut handle = 0;
        let base = wire.as_mut_ptr() as usize;
        let expected = 0xf012_3456_7654_3210usize;
        assert_eq!(
            create(
                fixed(ENCODE, base, 80, &mut size as *mut _ as usize),
                &mut handle
            ),
            OK
        );
        let mut args = [
            handle,
            desc.as_ptr() as usize,
            format.as_mut_ptr() as usize,
            expected,
        ];
        let slots = args.as_mut_ptr() as usize;
        format[16] = 0x0a;
        assert_eq!(procedure::invoke2(slots), Err(UNSUPPORTED));
        assert_eq!((size, wire), (0, [u64::MAX; 10]));
        assert_eq!(format[16], 0x0a);
        format[16] = 11;
        assert_eq!(procedure::invoke2(slots), Ok(0));
        assert_eq!(size, 64);
        assert_eq!(wire[7], expected as u64);
        assert_eq!((wire[8], wire[9]), (u64::MAX, u64::MAX));
        assert_eq!(reset(handle, fixed(DECODE, base, size, 0)), OK);
        args[3] = 0;
        assert_eq!(procedure::invoke2(slots), Ok(expected as isize));
        assert_eq!(args[3], 0);
        assert_eq!(format[16], 11);
        assert_eq!(free(handle), OK);
    }
}
