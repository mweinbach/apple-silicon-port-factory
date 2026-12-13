use super::*;
use crate::strings::{read_ansi_z, read_wide_z};

#[test]
fn uuid_syntax_field_order_nil_and_hash() {
    unsafe {
        let text = b"DEADBEEF-deAd-bEEF-1021-355689A0F48a\0";
        let id = [
            0xef, 0xbe, 0xad, 0xde, 0xad, 0xde, 0xef, 0xbe, 0x10, 0x21, 0x35, 0x56, 0x89, 0xa0, 0xf4, 0x8a,
        ];
        let mut storage = [0x55u8; 18];
        let out = storage.as_mut_ptr().add(1);
        let mut status_bytes = [0xa5u8; 6];
        let status = status_bytes.as_mut_ptr().add(1).cast::<i32>();
        assert_eq!(UuidFromStringA(text.as_ptr(), out), OK);
        assert_eq!(out.cast::<Uuid>().read_unaligned(), id);
        assert_eq!(UuidEqual(out, id.as_ptr(), status), 1);
        assert_eq!(status_bytes, [0xa5, 0, 0, 0, 0, 0xa5]);
        assert_eq!(UuidHash(out, status), 0xbf63);
        assert_eq!(UuidHash([255u8; 16].as_ptr(), status), 0xfe01);
        assert_eq!(UuidHash(ptr::null(), status), 0);
        assert_eq!(UuidIsNil(out, status), 0);
        assert_eq!(UuidEqual(ptr::null(), ptr::null(), status), 1);
        status.write_unaligned(-1);
        assert_eq!(UuidIsNil(ptr::null(), status), 1);
        assert_eq!(status.read_unaligned(), -1);
        for start in [0, 4, 6] {
            let mut left = [0u8; 16];
            let mut right = [0u8; 16];
            left[start] = 0xff;
            right[start + 1] = 1;
            assert_eq!(UuidCompare(left.as_ptr(), right.as_ptr(), status), -1);
            assert_eq!(UuidCompare(right.as_ptr(), left.as_ptr(), ptr::null_mut()), 1);
        }
        assert_eq!(UuidCompare(ptr::null(), out, status), -1);
        assert_eq!(UuidFromStringA(ptr::null(), out), OK);
        assert_eq!(UuidIsNil(out, status), 1);
        assert_eq!(UuidCreateNil(ptr::null_mut()), INVALID_ARG);
        assert_eq!(UuidFromStringA(text.as_ptr(), ptr::null_mut()), INVALID_ARG);

        let mut wide = [0x55u8; 76];
        let p = wide.as_mut_ptr().add(1).cast::<u16>();
        for (i, &c) in text.iter().enumerate() {
            p.add(i).write_unaligned(u16::from(c));
        }
        assert_eq!(UuidFromStringW(p, out), OK);
        for i in 0..36 {
            let mut bad = *text;
            bad[i] = b'g';
            assert_eq!(UuidFromStringA(bad.as_ptr(), out), INVALID_STRING_UUID);
            p.add(i).write_unaligned(0x100 + u16::from(text[i]));
            assert_eq!(UuidFromStringW(p, out), INVALID_STRING_UUID);
            p.add(i).write_unaligned(u16::from(text[i]));
        }
        assert_eq!(UuidFromStringA(b"\0".as_ptr(), out), INVALID_STRING_UUID);
        assert_eq!(
            UuidFromStringA(b"00000000-0000-0000-0000-0000000000000\0".as_ptr(), out),
            INVALID_STRING_UUID
        );
        assert_eq!(
            UuidFromStringA(b"{00000000-0000-0000-0000-000000000000}\0".as_ptr(), out),
            INVALID_STRING_UUID
        );
        assert_eq!(out.cast::<Uuid>().read_unaligned(), id);
        assert_eq!((storage[0], storage[17]), (0x55, 0x55));
        assert_eq!(UuidFromStringW(ptr::null(), out), OK);
        assert_eq!(out.cast::<Uuid>().read_unaligned(), [0; 16]);
    }
}

#[test]
fn sequential_uuid_uses_local_multicast_node_and_increasing_ticks() {
    unsafe {
        let mut first = [0u8; 16];
        let mut next = [0u8; 16];
        assert_eq!(UuidCreateSequential(ptr::null_mut()), INVALID_ARG);
        assert_eq!(UuidCreateSequential(first.as_mut_ptr()), UUID_LOCAL_ONLY);
        assert_eq!(I_UuidCreate(next.as_mut_ptr()), UUID_LOCAL_ONLY);
        assert_eq!(first[7] >> 4, 1);
        assert_eq!(next[7] >> 4, 1);
        assert_eq!(first[8] & 0xc0, 0x80);
        assert_eq!(first[10] & 1, 1);
        assert_eq!(&first[8..], &next[8..]);
        let ticks = |id: Uuid| u64::from_le_bytes(id[..8].try_into().unwrap()) & ((1 << 60) - 1);
        assert!(ticks(next) > ticks(first));
    }
}

#[test]
fn text_bindings_split_without_enabling_a_transport() {
    unsafe {
        let input = b"00000000-0000-0000-c000-000000000046@ncacn_np:.[endpoint=\\pipe\\test,opt=1,kind=a\\:b]\0";
        let mut outputs = [ptr::null_mut(); 5];
        let [obj, proto, addr, endpoint, options] = &mut outputs;
        assert_eq!(
            RpcStringBindingParseA(input.as_ptr(), obj, proto, addr, endpoint, options),
            OK
        );
        for (slot, expected) in outputs.iter_mut().zip([
            "00000000-0000-0000-c000-000000000046",
            "ncacn_np",
            ".",
            "pipetest",
            "opt=1,kind=a:b",
        ]) {
            assert_eq!(read_ansi_z(*slot, 256), expected);
            assert_eq!(RpcStringFreeA(slot), OK);
            assert!(slot.is_null());
        }
        let mut h = 1usize;
        assert_eq!(RpcBindingFromStringBindingA(input.as_ptr(), &mut h), 1703);
        assert_eq!(h, 0);
        let none = ptr::null_mut();
        let mut only = ptr::null_mut();
        assert_eq!(
            RpcStringBindingParseA(input.as_ptr(), none, &mut only, none, none, none),
            OK
        );
        assert_eq!(read_ansi_z(only, 16), "ncacn_np");
        assert_eq!(RpcStringFreeA(&mut only), OK);
        assert_eq!(RpcStringBindingParseA(input.as_ptr(), none, none, none, none, none), OK);

        let bad_uuid = b"{00000000-0000-0000-c000-000000000046}@ncalrpc:[a]\0";
        assert_eq!(
            RpcStringBindingParseA(bad_uuid.as_ptr(), none, &mut only, none, none, none),
            INVALID_STRING_UUID
        );
        for bad in [
            "ncalrpc:[foo,bar]",
            "ncalrpc:[endpoint=x,endpoint=y]",
            "ncalrpc:[x]!",
            "ncalrpc:[x\\",
            "no-colon",
        ] {
            let bad = std::ffi::CString::new(bad).unwrap();
            let mut outputs = [ptr::dangling_mut(); 5];
            let [obj, proto, addr, endpoint, options] = &mut outputs;
            assert_eq!(
                RpcStringBindingParseA(bad.as_ptr().cast(), obj, proto, addr, endpoint, options),
                INVALID_STRING_BINDING
            );
            assert!(outputs.iter().all(|p| p.is_null()));
        }
        let alias: *mut *mut u8 = &mut only;
        assert_eq!(
            RpcStringBindingParseA(input.as_ptr(), none, alias, alias, none, none),
            INVALID_ARG
        );
        let mut slots = [0x55u8; 12];
        let slot = slots.as_mut_ptr().add(1);
        assert_eq!(
            RpcStringBindingParseA(input.as_ptr(), none, slot.cast(), slot.add(2).cast(), none, none),
            INVALID_ARG
        );
        assert_eq!((slots[0], slots[11]), (0x55, 0x55));
        assert_eq!(
            RpcStringBindingParseA(ptr::null(), none, &mut only, none, none, none),
            INVALID_ARG
        );
        assert!(only.is_null());
        let too_long = vec![b'x'; MAX_STRING];
        assert_eq!(
            RpcStringBindingParseA(too_long.as_ptr(), none, &mut only, none, none, none),
            STRING_TOO_LONG
        );
        let invalid = usize::MAX as *const u8;
        assert_eq!(
            RpcStringBindingParseA(invalid, none, &mut only, none, none, none),
            INVALID_ARG
        );
        assert!(only.is_null());
        assert_eq!(binding::component(invalid), Err(INVALID_ARG));
        assert_eq!(binding::component(invalid.cast::<u16>()), Err(INVALID_ARG));
        assert_eq!(
            RpcStringBindingParseA(input.as_ptr(), none, usize::MAX as *mut *mut u8, none, none, none),
            INVALID_ARG
        );
        let mut untouched = [0xa5u8; 16];
        assert_eq!(UuidFromStringA(invalid, untouched.as_mut_ptr()), INVALID_STRING_UUID);
        assert_eq!(untouched, [0xa5; 16]);

        #[repr(align(4096))]
        struct Pages([u8; 8192]);
        let mut pages = Pages([0; 8192]);
        let protocol = pages.0.as_mut_ptr().add(4095).cast::<u16>();
        protocol.cast::<[u16; 8]>().write_unaligned(b"ncalrpc\0".map(u16::from));
        assert_eq!(binding::component(protocol).unwrap(), b"ncalrpc".map(u16::from));
        assert_eq!(binding::bounded(protocol, 7), Err(STRING_TOO_LONG));
        assert_eq!(binding::bounded(protocol, 8).unwrap(), b"ncalrpc".map(u16::from));
    }
}

#[test]
fn raw_components_round_trip_ansi_bytes_and_unaligned_wchars() {
    unsafe {
        let none = ptr::null();
        let mut s = ptr::null_mut();
        let ep = b"opaque\xff,x=y[3]\0";
        assert_eq!(
            RpcStringBindingComposeA(none, b"ncalrpc\0".as_ptr(), none, ep.as_ptr(), none, &mut s),
            OK
        );
        let mut result = ptr::null_mut();
        let skip = ptr::null_mut();
        assert_eq!(RpcStringBindingParseA(s, skip, skip, skip, &mut result, skip), OK);
        assert_eq!(std::ffi::CStr::from_ptr(result.cast()).to_bytes_with_nul(), ep);
        let mut handle = 1;
        assert_eq!(RpcBindingFromStringBindingA(s, &mut handle), INVALID_STRING_BINDING);
        assert_eq!(handle, 0);
        assert_eq!(RpcStringFreeA(&mut result), OK);
        assert_eq!(RpcStringFreeA(&mut s), OK);
        assert_eq!(RpcStringBindingComposeA(none, none, none, none, none, &mut s), OK);
        assert_eq!(s.read(), 0);
        assert_eq!(RpcStringFreeA(&mut s), OK);
        assert_eq!(
            RpcStringBindingComposeA(none, none, none, none, none, skip),
            INVALID_ARG
        );

        let proto = crate::strings::to_wide_z("ncalrpc");
        let opts = crate::strings::to_wide_z("k=a[b],v=2");
        let mut raw = [0xa5u8; 9];
        let input = raw.as_mut_ptr().add(1).cast::<u16>();
        input.cast::<[u16; 4]>().write_unaligned([0xd800, 0x2c, 0x5d, 0]);
        let mut wide = ptr::null_mut();
        let none = ptr::null();
        assert_eq!(
            RpcStringBindingComposeW(none, proto.as_ptr(), none, input, opts.as_ptr(), &mut wide),
            OK
        );
        let mut output_storage = [0xa5u8; 10];
        let endpoint = output_storage.as_mut_ptr().add(1).cast::<*mut u16>();
        let mut options = ptr::null_mut();
        let skip = ptr::null_mut();
        assert_eq!(
            RpcStringBindingParseW(wide, skip, skip, skip, endpoint, &mut options),
            OK
        );
        handle = 1;
        assert_eq!(RpcBindingFromStringBindingW(wide, &mut handle), INVALID_STRING_BINDING);
        assert_eq!(handle, 0);
        assert_eq!(
            endpoint.read_unaligned().cast::<[u16; 4]>().read_unaligned(),
            [0xd800, 0x2c, 0x5d, 0]
        );
        assert_eq!(read_wide_z(options, 64), "k=a[b],v=2");
        assert_eq!(RpcStringFreeW(&mut options), OK);
        assert_eq!(RpcStringFreeW(endpoint), OK);
        assert!(endpoint.read_unaligned().is_null());
        assert_eq!((output_storage[0], output_storage[9]), (0xa5, 0xa5));
        assert_eq!(RpcStringFreeW(&mut wide), OK);
    }
}

#[test]
fn binding_copies_are_independent_and_preserve_address_and_object() {
    unsafe {
        let text = "ab123456-1234-1234-abcd-0123456789ab@ncalrpc:localhost[α\\,x]";
        let mut original = 0;
        assert_eq!(
            RpcBindingFromStringBindingW(crate::strings::to_wide_z(text).as_ptr(), &mut original),
            OK
        );
        let mut bytes = [0x55u8; 10];
        let slot = bytes.as_mut_ptr().add(1).cast::<usize>();
        assert_eq!(RpcBindingCopy(original, slot), OK);
        let copy = slot.read_unaligned();
        assert_ne!(copy, original);
        assert_eq!(RpcBindingReset(copy), OK);
        let mut s = ptr::null_mut();
        assert_eq!(RpcBindingToStringBindingA(copy, &mut s), OK);
        assert_eq!(
            read_ansi_z(s, 128),
            "ab123456-1234-1234-abcd-0123456789ab@ncalrpc:localhost"
        );
        assert_eq!(RpcStringFreeA(&mut s), OK);
        assert_eq!(RpcBindingFree(slot), OK);
        assert_eq!(slot.read_unaligned(), 0);
        assert_eq!(RpcBindingReset(copy), INVALID_BINDING);
        assert_eq!(RpcBindingToStringBindingA(copy, &mut s), INVALID_BINDING);
        assert!(s.is_null());
        let mut wide = ptr::null_mut();
        assert_eq!(RpcBindingToStringBindingW(original, &mut wide), OK);
        assert_eq!(read_wide_z(wide, 128), text);
        assert_eq!(RpcStringFreeW(&mut wide), OK);
        let mut transport = 0;
        assert_eq!(I_RpcBindingInqTransportType(original, &mut transport), OK);
        assert_eq!(transport, 4);
        assert_eq!(RpcBindingFree(&mut original), OK);
        assert_eq!(RpcBindingCopy(original, slot), INVALID_BINDING);
        assert_eq!(RpcBindingCopy(original, ptr::null_mut()), INVALID_ARG);
    }
}

#[test]
fn uuid_and_binding_heap_extents_cover_the_entire_slot_and_terminator() {
    unsafe {
        let short = I_RpcAllocate(15).cast::<u8>();
        assert!(!short.is_null());
        short.write_bytes(0x41, 15);
        let mut status = -1;
        assert_eq!(UuidHash(short, &mut status), 0);
        assert_eq!(status, INVALID_ARG);
        assert_eq!(UuidCreateNil(short), INVALID_ARG);
        assert_eq!(short.cast::<[u8; 15]>().read_unaligned(), [0x41; 15]);
        assert_eq!(binding::component(short), Err(INVALID_ARG));
        assert_eq!(binding::component(short.cast::<u16>()), Err(INVALID_ARG));
        short.add(14).write(0);
        assert_eq!(binding::component(short).unwrap(), [0x41; 14]);
        assert_eq!(binding::component(short.cast::<u16>()), Err(INVALID_ARG));
        short.add(12).cast::<u16>().write_unaligned(0);
        assert_eq!(binding::component(short.cast::<u16>()).unwrap(), [0x4141; 6]);
        I_RpcFree(short.cast());
    }
}

#[test]
fn uuid_strings_preserve_existing_format_and_round_trip_unaligned_slots() {
    unsafe {
        let uuid = [
            0xef, 0xbe, 0xad, 0xde, 0xad, 0xde, 0xef, 0xbe, 0x10, 0x21, 0x35, 0x56, 0x89, 0xa0, 0xf4, 0x8a,
        ];
        let expected = "DEADBEEF-DEAD-BEEF-1021-355689A0F48A";
        let mut output = [0x55u8; 10];
        let slot = output.as_mut_ptr().add(1).cast::<*mut u8>();
        let mut decoded = [0u8; 16];
        assert_eq!(UuidToStringA(uuid.as_ptr(), slot), OK);
        assert_eq!(read_ansi_z(slot.read_unaligned(), 37), expected);
        assert_eq!(UuidFromStringA(slot.read_unaligned(), decoded.as_mut_ptr()), OK);
        assert_eq!(decoded, uuid);
        assert_eq!(RpcStringFreeA(slot), OK);
        assert!(slot.read_unaligned().is_null());
        let wide = slot.cast::<*mut u16>();
        assert_eq!(UuidToStringW(uuid.as_ptr(), wide), OK);
        assert_eq!(read_wide_z(wide.read_unaligned(), 37), expected);
        assert_eq!(RpcStringFreeW(wide), OK);
        assert!(wide.read_unaligned().is_null());
        assert_eq!(UuidToStringW(ptr::null(), wide), INVALID_ARG);
        assert_eq!((output[0], output[9]), (0x55, 0x55));
    }
}

#[test]
fn binding_metadata_rejects_unsupported_options_and_stale_handles() {
    unsafe {
        for (text, expected) in [
            ("ncacn_ip_tcp:localhost[80]", 1703),
            ("unknown:localhost", 1704),
            ("ncalrpc:elsewhere", 1707),
            ("ncalrpc:[ep,security=packet]", 1724),
            ("ncalrpc:[security\\=packet]", 1724),
        ] {
            let mut handle = 42;
            let wide = crate::strings::to_wide_z(text);
            assert_eq!(RpcBindingFromStringBindingW(wide.as_ptr(), &mut handle), expected);
            assert_eq!(handle, 0);
        }
        let mut handle = 0;
        let text = b"00000000-0000-0000-0000-000000000000@ncalrpc:.[x]\0";
        assert_eq!(RpcBindingFromStringBindingA(text.as_ptr(), &mut handle), OK);
        let mut rendered = ptr::null_mut();
        assert_eq!(RpcBindingToStringBindingA(handle, &mut rendered), OK);
        assert_eq!(read_ansi_z(rendered, 64), "ncalrpc:.[x]");
        assert_eq!(RpcStringFreeA(&mut rendered), OK);
        let mut stale = handle;
        assert_eq!(RpcBindingFree(&mut handle), OK);
        assert_eq!(RpcBindingFromStringBindingA(text.as_ptr(), &mut handle), OK);
        assert_ne!(handle, stale);
        assert_eq!(RpcBindingFree(&mut stale), INVALID_BINDING);
        assert_eq!(RpcBindingReset(handle), OK);
        assert_eq!(RpcBindingFree(&mut handle), OK);
    }
}

#[test]
fn ndr_empty_buffer_ownership_survives_binding_release_and_rejects_substitution() {
    unsafe {
        let mut msg = [0u8; 80];
        let mut stub = [0u8; 400];
        let mut handle = 0;
        assert_eq!(RpcBindingFromStringBindingA(b"ncalrpc:\0".as_ptr(), &mut handle), OK);
        NdrClientInitializeNew(msg.as_mut_ptr(), stub.as_mut_ptr(), [0u8; 24].as_ptr(), 0);
        let original = NdrGetBuffer(stub.as_mut_ptr(), 0, handle);
        assert!(!original.is_null());
        assert_eq!(original as usize % 8, 0);
        let address = stub.as_mut_ptr() as usize;
        assert_eq!(ndr::stub::simple(address, [1u8].as_ptr() as usize, 1, true), Err(BAD_STUB_DATA));
        let slot = msg.as_mut_ptr().add(16).cast::<*mut u8>();
        let mut foreign = [0x5au8; 8];
        slot.write_unaligned(foreign.as_mut_ptr());
        assert_eq!(ndr::stub::get_buffer(address, 8, handle), Err(INVALID_ARG));
        assert_eq!(ndr::stub::free_buffer(address), Err(INVALID_ARG));
        assert_eq!(foreign, [0x5a; 8]);
        slot.write_unaligned(original);
        assert_eq!(RpcBindingFree(&mut handle), OK);
        assert_eq!(ndr::stub::free_buffer(address), Ok(()));
        assert_eq!(ndr::message::release(address, msg.as_mut_ptr() as usize), Err(INVALID_ARG));
    }
}

#[test]
fn ndr_reply_ownership_rejects_copied_stubs_and_retires_only_local_bounds() {
    unsafe {
        let mut raw_msg = [0u8; 81];
        let mut raw_stub = [0u8; 401];
        let msg = raw_msg.as_mut_ptr().add(1);
        let stub = raw_stub.as_mut_ptr().add(1);
        let owner = stub as usize;
        let desc = [0usize; 3];
        let mut binding = 0;
        assert_eq!(RpcBindingFromStringBindingA(b"ncalrpc:[unused]\0".as_ptr(), &mut binding), OK);
        assert_eq!(
            ndr::stub::initialize(owner + 24, owner, desc.as_ptr() as usize, Some(0)),
            Err(BAD_STUB_DATA)
        );
        assert_eq!(raw_stub, [0; 401]);
        NdrClientInitializeNew(msg, stub, desc.as_ptr().cast(), 0);
        let request = NdrGetBuffer(stub, 9, binding) as usize;
        assert_ne!(request, 0);
        let bounds = stub.add(16).cast::<[usize; 2]>();
        bounds.write_unaligned([request + 1, request + 9]);
        stub.add(8).cast::<usize>().write_unaligned(request + 1);
        let mut copy = raw_stub;
        let copied = copy.as_mut_ptr().add(1) as usize;
        assert_eq!(ndr::stub::free_buffer(copied), Err(INVALID_ARG));
        assert_eq!(ndr::stub::get_buffer(copied, 8, binding), Err(INVALID_ARG));
        assert_eq!(ndr::stub::window(copied, 1, 1, true).err(), Some(BAD_STUB_DATA));
        assert_eq!(ndr::stub::window(owner, 1, 8, true).unwrap().limit, request + 9);
        assert_eq!(copy, raw_stub);

        let next = NdrGetBuffer(stub, 10, binding) as usize;
        assert_ne!(next, 0);
        assert_ne!(next, request);
        assert_eq!(bounds.read_unaligned(), [0, 0]);
        bounds.write_unaligned([next + 1, 0]);
        stub.add(8).cast::<usize>().write_unaligned(next + 2);
        let byte = [0x5au8];
        assert_eq!(ndr::stub::simple(owner, byte.as_ptr() as usize, 1, true), Ok(()));
        assert_eq!(*((next + 2) as *const u8), 0x5a);
        NdrFreeBuffer(stub);
        assert_eq!(bounds.read_unaligned(), [0, 0]);
        assert_eq!(stub.add(8).cast::<usize>().read_unaligned(), next + 3);
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 10);
        assert_eq!(ndr::stub::simple(owner, byte.as_ptr() as usize, 1, true), Err(BAD_STUB_DATA));
        assert_eq!(RpcBindingFree(&mut binding), OK);
    }
}

#[test]
fn ndr_heap_bounds_survive_descriptor_offsets_and_interior_wire_cursors() {
    unsafe {
        use ndr::stub::values::{self, Kind};

        let short = NdrOleAllocate(7).cast::<u8>();
        assert!(!short.is_null());
        short.write_bytes(0x61, 7);
        let base = short as usize;
        assert_eq!(ndr::read::<u32>(base, 3), Ok(0x6161_6161));
        assert_eq!(ndr::read::<u32>(base, 4), Err(BAD_STUB_DATA));

        let mut storage = [0u8; 401];
        let mut wire = [u64::MAX; 4];
        let stub = storage.as_mut_ptr().add(1);
        let start = value_buffer(stub, &mut wire, 0);
        let message = stub as usize;
        let fmt = [0x22u8, 0x5c];
        let encode = || values::marshal(Kind::ConformantString, message, base, fmt.as_ptr() as usize);
        assert_eq!(encode(), Err(1734));
        assert_eq!(wire, [u64::MAX; 4]);
        assert_eq!(ndr::read::<usize>(message, 8), Ok(start));
        short.add(6).write(0);
        assert!(encode().unwrap().is_null());
        assert_eq!(ndr::read::<[u32; 3]>(start, 0), Ok([7, 0, 7]));
        assert_eq!(ndr::read::<[u8; 7]>(start, 12), Ok(*b"aaaaaa\0"));

        // A descriptor with a forged end cannot authorize access to the
        // adjacent byte in the allocator's rounded-up host region.
        ndr::stub::set(message, 8, [base + 4, base, base + 8]);
        let mut scalar = 0xfeed_faceu32;
        for writing in [false, true] {
            assert_eq!(
                ndr::stub::simple(message, ptr::addr_of_mut!(scalar) as usize, 8, writing),
                Err(BAD_STUB_DATA)
            );
            assert_eq!(scalar, 0xfeed_face);
            assert_eq!(ndr::read::<usize>(message, 8), Ok(base + 4));
            assert_eq!(short.cast::<[u8; 7]>().read_unaligned(), *b"aaaaaa\0");
        }
        NdrOleFree(short.cast());
    }
}

#[test]
fn rpc_status_mappings_and_error_text_preserve_boundaries() {
    unsafe {
        for (code, expected) in [
            (0, 0),
            (6, 0xc003_0005),
            (14, 0xc000_0017),
            (1700, 0xc002_0001),
            (1728, 0xc002_001d),
            (1729, 1729),
            (1731, 1731),
            (1738, 1738),
            (1753, 0xc002_0036),
            (1771, 0xc002_0048),
            (1772, 0xc003_0001),
            (1776, 1776),
            (1783, 0xc003_000c),
            (1900, 0xc002_004d),
            (1918, 0xc003_0061),
            (9999, 9999),
        ] {
            assert_eq!(I_RpcMapWin32Status(code) as u32, expected);
        }
        assert_eq!(NdrProxyErrorHandler(0), 0);
        assert_eq!(NdrProxyErrorHandler(1722) as u32, 0x8007_06ba);
        assert_eq!(NdrProxyErrorHandler(0x8000_4005) as u32, 0x8000_4005);
        assert_eq!(NdrProxyErrorHandler(0x10001) as u32, 0x8007_0001);
        for code in [0x8000_0002, 0xc000_0005, 0xc000_00fd, 0xc000_0194, 0xc000_0235] {
            assert_eq!(RpcExceptionFilter(code), 0);
            assert_eq!(I_RpcExceptionFilter(code), 0);
        }
        assert_eq!(RpcExceptionFilter(1722), 1);
        let mut bytes = [0xa5u8; 10];
        let comm = bytes.as_mut_ptr().add(1).cast::<u32>();
        let fault = comm.add(1);
        for code in 0..10000 {
            let is_comm = [6, 1702, 1717, 1722, 1723, 1727, 1728, 1730, 1732, 1745, 1753, 1820].contains(&code);
            assert_eq!(NdrMapCommAndFaultStatus(ptr::null_mut(), comm, fault, code), OK);
            assert_eq!(comm.read_unaligned(), if is_comm { code as u32 } else { 0 });
            assert_eq!(fault.read_unaligned(), if is_comm { 0 } else { code as u32 });
        }
        assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
        assert_eq!(
            NdrMapCommAndFaultStatus(ptr::null_mut(), comm, ptr::null_mut(), 1722),
            INVALID_ARG
        );
        let mut buf = [0xa5u8; 514];
        let wide = buf.as_mut_ptr().add(1).cast::<u16>();
        assert_eq!(DceErrorInqTextW(1705, wide), OK);
        assert_eq!(read_wide_z(wide, 256), "Invalid string UUID.\r\n");
        assert_eq!(DceErrorInqTextA(35, buf.as_mut_ptr()), OK);
        assert_eq!(read_ansi_z(buf.as_ptr(), 256), "Not an RPC error.\r\n");
        assert_eq!(DceErrorInqTextA(5, buf.as_mut_ptr()), OK);
        assert_eq!(read_ansi_z(buf.as_ptr(), 256), "Access is denied.\r\n");
        assert_eq!(DceErrorInqTextA(0, ptr::null_mut()), INVALID_ARG);
        assert_eq!(buf[513], 0xa5);
    }
}

#[test]
fn rpc_metadata_spans_reject_wrapping_addresses_before_writes() {
    unsafe {
        let invalid = (usize::MAX - 2) as *mut u8;
        let mut bytes = [0xa5u8; 25];
        let p = bytes.as_mut_ptr().add(1);
        let mut text = ptr::null_mut();
        assert_eq!(UuidCreate(invalid), INVALID_ARG);
        assert_eq!(UuidCreateNil(invalid), INVALID_ARG);
        assert_eq!(UuidCreateSequential(invalid), INVALID_ARG);
        assert_eq!(UuidFromStringW(ptr::null(), invalid), INVALID_ARG);
        assert_eq!(UuidToStringA(invalid, &mut text), INVALID_ARG);
        assert!(text.is_null());
        let mut status = OK;
        assert_eq!(UuidEqual(invalid, ptr::null(), &mut status), 0);
        assert_eq!(status, INVALID_ARG);
        status = OK;
        assert_eq!(UuidHash(invalid, &mut status), 0);
        assert_eq!(status, INVALID_ARG);
        assert_eq!(UuidIsNil(p, invalid.cast()), 0);
        assert_eq!(RpcIfInqId(invalid, p), INVALID_ARG);
        assert_eq!(RpcIfInqId(p, invalid), INVALID_ARG);
        assert_eq!(RpcAsyncInitializeHandle(invalid, 112), INVALID_ARG);
        assert_eq!(DceErrorInqTextA(1705, invalid), INVALID_ARG);
        assert_eq!(DceErrorInqTextW(1705, invalid.cast()), INVALID_ARG);
        assert_eq!(
            NdrMapCommAndFaultStatus(ptr::null_mut(), p.cast(), invalid.cast(), 1722),
            INVALID_ARG
        );
        assert_eq!(bytes, [0xa5; 25]);
        assert_eq!(RpcBindingFree(invalid.cast()), INVALID_ARG);
        assert_eq!(RpcBindingCopy(0, invalid.cast()), INVALID_ARG);
        assert_eq!(I_RpcBindingInqTransportType(0, invalid.cast()), INVALID_ARG);
        assert_eq!(
            MesDecodeIncrementalHandleCreate(0, 1, invalid.cast()),
            INVALID_ARG
        );
    }
}

#[test]
fn rpc_allocators_interface_id_and_async_initialization() {
    unsafe {
        let p = I_RpcAllocate(37);
        assert_eq!(crate::heap::size(p), Some(37));
        I_RpcFree(p);
        I_RpcFree(ptr::null_mut());
        let p = NdrOleAllocate(0);
        assert_eq!(crate::heap::size(p), Some(0));
        NdrOleFree(p);
        assert!(NdrOleAllocate(usize::MAX).is_null());
        NdrOleFree(ptr::null_mut());

        let mut spec = [0u8; 25];
        for (i, c) in spec[5..].iter_mut().enumerate() {
            *c = i as u8;
        }
        let mut buf = [0xccu8; 114];
        let p = buf.as_mut_ptr().add(1);
        assert_eq!(RpcIfInqId(spec.as_ptr().add(1), p), OK);
        assert_eq!(&buf[1..21], &spec[5..]);
        assert_eq!(buf[21], 0xcc);
        assert_eq!(RpcIfInqId(ptr::null(), p), INVALID_ARG);
        buf.fill(0xcc);
        assert_eq!(RpcAsyncInitializeHandle(p, 111), INVALID_ARG);
        assert_eq!(RpcInitializeAsyncHandle(p, 113), INVALID_ARG);
        assert_eq!(RpcAsyncInitializeHandle(ptr::null_mut(), 112), INVALID_ARG);
        assert_eq!(buf, [0xcc; 114]);
        assert_eq!(RpcInitializeAsyncHandle(p, 112), OK);
        assert_eq!(p.cast::<[u32; 4]>().read_unaligned(), [112, 0x4359_5341, 0, 0]);
        assert_eq!(&buf[17..25], &[0; 8]);
        assert_eq!(&buf[25..33], &[0xcc; 8]);
        assert_eq!(&buf[33..41], &[0; 8]);
        assert_eq!(&buf[41..81], &[0xcc; 40]);
        assert_eq!(&buf[81..113], &[0; 32]);
        assert_eq!((buf[0], buf[113]), (0xcc, 0xcc));
    }
}

#[test]
fn full_pointer_queries_reject_table_aliases_before_growth_or_phase_changes() {
    unsafe {
        use ndr::full_pointer;

        let table = NdrFullPointerXlatInit(1, 1);
        assert!(!table.is_null());
        let key = table as usize;
        let header = table.cast::<[u8; 48]>().read_unaligned();
        let pointers = table.cast::<usize>().read_unaligned();
        let states = table.add(8).cast::<usize>().read_unaligned();
        let buckets = table.add(24).cast::<usize>().read_unaligned();
        for addr in [key + 39, pointers, pointers + 1, states, buckets] {
            assert_eq!(full_pointer::query_pointer(key, 123, 1, addr as _), Err(INVALID_ARG));
            assert_eq!(full_pointer::query_pointer(key, 0, 1, addr as _), Err(INVALID_ARG));
            assert_eq!(full_pointer::query_id(key, 2, 1, addr as _), Err(INVALID_ARG));
            assert_eq!(table.cast::<[u8; 48]>().read_unaligned(), header);
        }
        let mut id = 0;
        assert_eq!(full_pointer::query_pointer(key, 123, 1, &mut id), Ok(0));
        assert_eq!(id, 1);
        let mut resolved = 0;
        assert_eq!(full_pointer::query_id(key, 1, 1, &mut resolved), Ok(1));
        assert_eq!(resolved, 123);
        NdrFullPointerXlatFree(table);
    }
}

#[test]
fn full_pointer_tables_track_identity_phases_and_free_once() {
    unsafe {
        assert!(NdrFullPointerXlatInit(u32::MAX, 1).is_null());
        assert!(NdrFullPointerXlatInit(1, 0).is_null());
        let table = NdrFullPointerXlatInit(2, 1);
        assert!(!table.is_null());
        assert_eq!(table.add(16).cast::<u32>().read_unaligned(), 2);
        assert_eq!(table.add(40).cast::<[u32; 2]>().read_unaligned(), [1, 1]);
        let mut storage = [0xa5u8; 14];
        let pointer = storage.as_mut_ptr().add(1).cast::<*mut c_void>();
        let id = storage.as_mut_ptr().add(9).cast::<u32>();
        let a = 0xcafe_babeusize as *mut c_void;
        let b = 0xcafe_beefusize as *mut c_void;
        // A rejected output must not consume an ID or mark a phase.
        let invalid = (usize::MAX - 2) as *mut u32;
        assert_eq!(
            ndr::full_pointer::query_pointer(table as usize, b as usize, 1, invalid),
            Err(INVALID_ARG)
        );
        assert_eq!(
            ndr::full_pointer::query_id(table as usize, 2, 1, invalid.cast()),
            Err(INVALID_ARG)
        );
        assert_eq!(table.add(40).cast::<u32>().read_unaligned(), 1);
        pointer.write_unaligned(a);
        assert_eq!(NdrFullPointerQueryRefId(table, 0, 1, pointer), 1);
        assert_eq!(pointer.read_unaligned(), a);
        assert_eq!(NdrFullPointerQueryRefId(table, 2, 1, pointer), 0);
        assert!(pointer.read_unaligned().is_null());
        assert_eq!(table.add(16).cast::<u32>().read_unaligned(), 4);
        NdrFullPointerInsertRefId(table, 2, a);
        assert_eq!(NdrFullPointerQueryRefId(table, 2, 0, pointer), 0);
        assert_eq!(pointer.read_unaligned(), a);
        assert_eq!(NdrFullPointerQueryRefId(table, 2, 1, pointer), 1);
        assert_eq!(NdrFullPointerQueryPointer(table, b, 1, id), 0);
        assert_eq!(id.read_unaligned(), 3);
        assert_eq!(NdrFullPointerQueryPointer(table, b, 1, id), 1);
        assert_eq!(NdrFullPointerQueryPointer(table, b, 0, id), 0);
        assert_eq!(NdrFullPointerQueryPointer(table, a, 0, id), 0);
        assert_eq!(id.read_unaligned(), 2);
        assert_eq!(NdrFullPointerQueryPointer(table, ptr::null_mut(), 1, id), 1);
        assert_eq!(id.read_unaligned(), 0);
        assert_eq!(NdrFullPointerFree(table, b), 1);
        assert_eq!(NdrFullPointerFree(table, b), 0);
        assert_eq!(NdrFullPointerFree(table, ptr::null_mut()), 1);
        assert_eq!(NdrFullPointerFree(table, 42usize as *mut c_void), 0);
        assert_eq!(NdrFullPointerQueryPointer(table, b, 0x20, id), 1);
        assert_eq!(NdrFullPointerQueryRefId(table, 3, 0x20, pointer), 1);
        assert_eq!(pointer.read_unaligned(), b);
        assert_eq!(
            ndr::full_pointer::query_id(table as usize, u32::MAX, 1, pointer.cast()),
            Err(OUT_OF_MEMORY)
        );
        assert_eq!(pointer.read_unaligned(), b);
        assert_eq!((storage[0], storage[13]), (0xa5, 0xa5));
        NdrFullPointerXlatFree(table);
        assert_eq!(
            ndr::full_pointer::query_pointer(table as usize, a as usize, 1, id),
            Err(INVALID_ARG)
        );
        let table = NdrFullPointerXlatInit(0, 2);
        assert!(!table.is_null());
        assert_eq!(table.add(16).cast::<u32>().read_unaligned(), 512);
        assert_eq!(NdrFullPointerQueryPointer(table, a, 0, id), 0);
        assert_eq!(id.read_unaligned(), 1);
        assert_eq!(NdrFullPointerQueryRefId(table, 1, 0, pointer), 0);
        assert_eq!(pointer.read_unaligned(), a);
        NdrFullPointerXlatFree(table);
    }
}

#[test]
fn ndr_initialization_and_buffers_respect_caller_fields_and_ownership() {
    unsafe {
        let mut raw_msg = [0xccu8; 82];
        let mut raw_stub = [0xccu8; 402];
        let mut raw_desc = [0xccu8; 26];
        let msg = raw_msg.as_mut_ptr().add(1);
        let stub = raw_stub.as_mut_ptr().add(1);
        let desc = raw_desc.as_mut_ptr().add(1);
        desc.cast::<[usize; 3]>().write_unaligned([0x1111, 0x2222, 0x3333]);
        NdrClientInitializeNew(msg, stub, desc, 7);
        assert_eq!(msg.cast::<usize>().read_unaligned(), 0);
        assert_eq!(msg.add(8).cast::<u32>().read_unaligned(), 0x10);
        assert_eq!(msg.add(28).cast::<u32>().read_unaligned(), 0x8007);
        assert_eq!(msg.add(40).cast::<usize>().read_unaligned(), 0x1111);
        assert_eq!(msg.add(48).cast::<usize>().read_unaligned(), 0);
        assert_eq!(msg.add(72).cast::<u32>().read_unaligned(), 0);
        assert_eq!(&raw_msg[17..29], &[0xcc; 12]);
        assert_eq!(stub.cast::<usize>().read_unaligned(), msg as usize);
        assert_eq!(&raw_stub[9..17], &[0xcc; 8]);
        assert_eq!(&raw_stub[17..33], &[0; 16]);
        assert_eq!(&raw_stub[33..41], &[0xcc; 8]);
        assert_eq!(stub.add(56).read(), 1);
        assert_eq!(stub.add(120).cast::<[usize; 3]>().read_unaligned(), [0x2222, 0x3333, 0]);
        assert_eq!(stub.add(168).cast::<usize>().read_unaligned(), desc as usize);
        assert_eq!(&raw_stub[177..185], &[0xcc; 8]);
        assert_eq!(stub.add(192).cast::<u32>().read_unaligned(), 0xcccc_0000);
        assert_eq!(stub.add(196).cast::<u32>().read_unaligned(), 2);
        assert_eq!(&raw_stub[289..321], &[0; 32]);
        assert_eq!(&raw_stub[321..], &[0xcc; 81]);

        let mut h = 0;
        assert_eq!(RpcBindingFromStringBindingA(b"ncalrpc:[unused]\0".as_ptr(), &mut h), OK);
        assert_eq!(ndr::stub::get_buffer(stub as usize, 10, 0), Err(INVALID_BINDING));
        assert_eq!(ndr::stub::get_buffer(stub as usize, u32::MAX, h), Err(BAD_STUB_DATA));
        let buffer = NdrGetBuffer(stub, 10, h);
        assert!(!buffer.is_null());
        assert_eq!(msg.cast::<usize>().read_unaligned(), h);
        assert_eq!(msg.add(16).cast::<*mut u8>().read_unaligned(), buffer);
        assert_eq!(msg.add(24).cast::<u32>().read_unaligned(), 10);
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 10);
        assert_eq!(stub.add(8).cast::<*mut u8>().read_unaligned(), buffer);
        assert_eq!(stub.add(192).cast::<u16>().read_unaligned(), 0x200);
        assert_eq!(&raw_stub[17..33], &[0; 16]);
        let scalar = [1, 2, 3, 4];
        NdrSimpleTypeMarshall(stub, scalar.as_ptr(), 8);
        assert_eq!(buffer.cast::<[u8; 4]>().read_unaligned(), scalar);
        msg.add(24).cast::<u32>().write_unaligned(11);
        stub.add(16)
            .cast::<[usize; 2]>()
            .write_unaligned([buffer as usize, buffer as usize + 16]);
        assert_eq!(
            ndr::stub::simple(stub as usize, scalar.as_ptr() as usize, 8, true),
            Err(BAD_STUB_DATA)
        );
        assert_eq!(stub.add(8).cast::<*mut u8>().read_unaligned(), buffer.add(4));
        msg.add(24).cast::<u32>().write_unaligned(10);
        stub.add(8).cast::<*mut u8>().write_unaligned(buffer.add(8));
        assert_eq!(
            ndr::stub::simple(stub as usize, scalar.as_ptr() as usize, 8, true),
            Err(BAD_STUB_DATA)
        );
        stub.add(16).cast::<[usize; 2]>().write_unaligned([0, 0]);
        let mut duplicate = raw_msg;
        assert_eq!(
            ndr::message::release(stub as usize, duplicate.as_mut_ptr().add(1) as usize),
            Err(INVALID_ARG)
        );
        NdrFreeBuffer(stub);
        NdrFreeBuffer(stub);
        assert_eq!(msg.add(24).cast::<u32>().read_unaligned(), 10);
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 10);
        assert_eq!(stub.add(192).cast::<u16>().read_unaligned(), 0);
        assert_eq!(ndr::message::release(stub as usize, msg as usize), Err(INVALID_ARG));
        assert_eq!(
            ndr::stub::simple(stub as usize, scalar.as_ptr() as usize, 8, true),
            Err(BAD_STUB_DATA)
        );
        assert_eq!(RpcBindingFree(&mut h), OK);

        let mut wire = [0u8; 16];
        let start = wire.as_mut_ptr() as usize;
        msg.add(16).cast::<usize>().write_unaligned(start);
        msg.add(24).cast::<u32>().write_unaligned(16);
        raw_stub.fill(0xcc);
        assert!(NdrServerInitializeNew(msg, stub, desc).is_null());
        assert_eq!(
            stub.add(8).cast::<[usize; 3]>().read_unaligned(),
            [start, start, start + 16]
        );
        assert_eq!(stub.add(56).read(), 0);
        assert_eq!(stub.add(176).cast::<usize>().read_unaligned(), 0);
        assert_eq!(
            (raw_stub[0], raw_stub[401], raw_msg[0], raw_msg[81]),
            (0xcc, 0xcc, 0xcc, 0xcc)
        );
        assert_eq!(
            ndr::stub::initialize(0, stub as usize, desc as usize, None),
            Err(BAD_STUB_DATA)
        );
        // Reply storage has separate ownership and bounds. The input range
        // remains available for identifying borrowed pointer referents.
        assert_eq!(RpcBindingFromStringBindingA(b"ncalrpc:[unused]\0".as_ptr(), &mut h), OK);
        let reply = NdrGetBuffer(stub, 4, h);
        assert_ne!(reply as usize, start);
        NdrSimpleTypeMarshall(stub, scalar.as_ptr(), 8);
        assert_eq!(reply.cast::<[u8; 4]>().read_unaligned(), scalar);
        assert_eq!(wire, [0; 16]);
        assert_eq!(stub.add(16).cast::<[usize; 2]>().read_unaligned(), [start, start + 16]);
        assert_eq!(
            ndr::stub::simple(stub as usize, scalar.as_ptr() as usize, 1, true),
            Err(BAD_STUB_DATA)
        );
        NdrFreeBuffer(stub);
        assert_eq!(stub.add(16).cast::<[usize; 2]>().read_unaligned(), [start, start + 16]);
        assert_eq!(RpcBindingFree(&mut h), OK);
    }
}

#[test]
fn ndr_scalar_alignment_narrowing_and_failure_are_checked_before_writes() {
    unsafe {
        let mut raw_stub = [0u8; 402];
        let stub = raw_stub.as_mut_ptr().add(1);
        let mut wire = [0xa5a5_a5a5_a5a5_a5a5u64; 3];
        let start = wire.as_mut_ptr() as usize;
        let cursor = stub.add(8).cast::<usize>();
        let mut value = [0u8; 10];
        let p = value.as_mut_ptr().add(1);
        stub.add(16).cast::<[usize; 2]>().write_unaligned([start, start + 24]);
        for (format, width, input, expected) in [
            (1, 1, 0xaa, 0xaa),
            (5, 2, 0xd800, 0xd800),
            (8, 4, 0xcafe_babe, 0xcafe_babe),
            (10, 4, 0x7fc1_2345, 0x7fc1_2345),
            (11, 8, u64::MAX, u64::MAX),
            (12, 8, 0x7ff8_0000_0000_0011, 0x7ff8_0000_0000_0011),
            (13, 2, 0x7fff, 0x7fff),
            (0xb8, 4, 0x1234_5678_8000_0001, 0xffff_ffff_8000_0001),
            (0xb9, 4, 0x1234_5678_8000_0001, 0x8000_0001),
        ] {
            wire.fill(0xa5a5_a5a5_a5a5_a5a5);
            cursor.write_unaligned(start + 1);
            p.cast::<u64>().write_unaligned(input);
            NdrSimpleTypeMarshall(stub, p, format);
            assert_eq!(cursor.read_unaligned(), start + width * 2);
            assert_eq!((start as *const u8).read(), 0xa5);
            for offset in 1..width {
                assert_eq!(((start + offset) as *const u8).read(), 0);
            }
            p.cast::<u64>().write_unaligned(0);
            cursor.write_unaligned(start + 1);
            NdrSimpleTypeUnmarshall(stub, p, format);
            assert_eq!(p.cast::<u64>().read_unaligned(), expected);
            assert_eq!(cursor.read_unaligned(), start + width * 2);
        }
        // Wine's simple FC_ENUM16 decoder accepts the entire unsigned range.
        // The complex decoder checks SHRT_MAX even on the input path.
        ((start + 2) as *mut u16).write_unaligned(u16::MAX);
        cursor.write_unaligned(start + 1);
        p.cast::<u64>().write_unaligned(u64::MAX);
        NdrSimpleTypeUnmarshall(stub, p, 13);
        assert_eq!(p.cast::<u64>().read_unaligned(), 0xffff_ffff_0000_ffff);
        assert_eq!(cursor.read_unaligned(), start + 4);
        let before = wire;
        cursor.write_unaligned(start + 1);
        p.cast::<u32>().write_unaligned(0x8000);
        assert_eq!(ndr::stub::simple(stub as usize, p as usize, 13, true), Err(1781));
        assert_eq!(cursor.read_unaligned(), start + 1);
        cursor.write_unaligned(start + 21);
        assert_eq!(
            ndr::stub::simple(stub as usize, p as usize, 8, true),
            Err(BAD_STUB_DATA)
        );
        assert_eq!(
            ndr::stub::simple(stub as usize, p as usize, 8, false),
            Err(BAD_STUB_DATA)
        );
        assert_eq!(
            ndr::stub::simple(stub as usize, p as usize, 0x15, false),
            Err(CANNOT_SUPPORT)
        );
        assert_eq!(wire, before);
        assert_eq!(cursor.read_unaligned(), start + 21);
        assert_eq!(p.cast::<u32>().read_unaligned(), 0x8000);
    }
}

#[test]
fn ndr_user_marshal_info_and_allocation_chain_follow_win64_offsets() {
    unsafe {
        let mut msg = [0u8; 80];
        let mut raw_stub = [0u8; 401];
        let mut cb = [0u8; 49];
        let mut info = [0xa5u8; 90];
        let mut buffer = [0u8; 16];
        let start = buffer.as_mut_ptr() as usize;
        let stub = raw_stub.as_mut_ptr().add(1);
        let callback = cb.as_mut_ptr().add(1);
        let out = info.as_mut_ptr().add(1);
        let alloc = NdrOleAllocate as *const () as usize;
        let free = NdrOleFree as *const () as usize;
        let desc = [0usize, alloc, free];
        NdrClientInitializeNew(msg.as_mut_ptr(), stub, desc.as_ptr().cast(), 0);
        let a = NdrAllocate(stub, 10);
        let b = NdrAllocate(stub, 24);
        assert_eq!(crate::heap::size(a), Some(40));
        assert_eq!(crate::heap::size(b), Some(48));
        let head = stub.add(312).cast::<usize>().read_unaligned();
        assert_eq!(head, b as usize + 24);
        assert_eq!((head as *const [u32; 3]).read_unaligned(), [0x4d45_4d4c, 24, 0]);
        let prev = ((head + 16) as *const usize).read_unaligned();
        assert_eq!(prev, a as usize + 16);
        assert_eq!((prev as *const [u32; 3]).read_unaligned(), [0x4d45_4d4c, 16, 0]);
        assert_eq!(((prev + 16) as *const usize).read_unaligned(), 0);
        assert_eq!(ndr::stub::allocate(stub as usize, usize::MAX), Err(BAD_STUB_DATA));
        assert_eq!(stub.add(312).cast::<usize>().read_unaligned(), head);
        NdrOleFree(b);
        NdrOleFree(a);

        msg.as_mut_ptr().add(16).cast::<usize>().write_unaligned(start);
        msg.as_mut_ptr().add(24).cast::<u32>().write_unaligned(16);
        stub.add(8).cast::<usize>().write_unaligned(start + 15);
        stub.add(224).cast::<usize>().write_unaligned(0x1234);
        callback.add(8).cast::<usize>().write_unaligned(stub as usize);
        callback.add(24).cast::<[u32; 2]>().write_unaligned([0x5553_5243, 2]);
        assert_eq!(NdrGetUserMarshalInfo(callback.cast(), 1, out), OK);
        assert_eq!(out.cast::<u32>().read_unaligned(), 1);
        assert_eq!(out.add(8).cast::<usize>().read_unaligned(), start + 15);
        assert_eq!(out.add(16).cast::<u32>().read_unaligned(), 1);
        assert_eq!(out.add(24).cast::<[usize; 3]>().read_unaligned(), [alloc, free, 0x1234]);
        assert_eq!(&info[49..89], &[0; 40]);
        assert_eq!((info[0], info[89]), (0xa5, 0xa5));
        stub.add(8).cast::<usize>().write_unaligned(start + 17);
        assert_eq!(NdrGetUserMarshalInfo(callback.cast(), 1, out), 1784);
        callback.add(28).cast::<u32>().write_unaligned(0);
        assert_eq!(NdrGetUserMarshalInfo(callback.cast(), 1, out), OK);
        assert_eq!(out.add(8).cast::<usize>().read_unaligned(), 0);
        assert_eq!(NdrGetUserMarshalInfo(callback.cast(), 2, out), INVALID_ARG);
        callback.add(24).cast::<u32>().write_unaligned(0);
        assert_eq!(NdrGetUserMarshalInfo(callback.cast(), 1, out), INVALID_ARG);
    }
}

#[test]
fn serialization_handles_reset_modes_without_owning_client_memory() {
    unsafe {
        let mut buffer = [0x55_55_55_55_55_55_55_55u64; 4];
        let mut ptr = buffer.as_mut_ptr().cast::<u8>();
        let mut size = 0xaaaa_aaaa;
        let mut bytes = [0xccu8; 10];
        let out = bytes.as_mut_ptr().add(1).cast::<usize>();
        assert_eq!(MesEncodeFixedBufferHandleCreate(ptr.add(1), 31, &mut size, out), 1784);
        assert_eq!(out.read_unaligned(), 0);
        assert_eq!(MesEncodeFixedBufferHandleCreate(ptr, 0, &mut size, out), INVALID_ARG);
        assert_eq!(
            MesEncodeFixedBufferHandleCreate(ptr, 32, ptr::null_mut(), out),
            INVALID_ARG
        );
        assert_eq!(MesEncodeFixedBufferHandleCreate(ptr, 32, &mut size, out), OK);
        let handle = out.read_unaligned();
        let msg = handle as *mut u8;
        assert_eq!(msg.add(56).read(), 1);
        assert_eq!(msg.add(400).cast::<u32>().read_unaligned(), 0);
        assert_eq!(msg.add(416).cast::<[u8; 2]>().read_unaligned(), [1, 1]);
        assert_eq!(msg.add(448).cast::<*mut u8>().read_unaligned(), ptr);
        assert_eq!(msg.add(456).cast::<u32>().read_unaligned(), 32);
        assert_eq!(
            msg.add(472).cast::<usize>().read_unaligned(),
            &mut size as *mut u32 as usize
        );
        assert_eq!(MesBufferHandleReset(handle, 3, 0, &mut ptr, 32, &mut size), INVALID_ARG);
        assert_eq!(
            MesBufferHandleReset(handle, 2, 99, &mut ptr, 32, &mut size),
            INVALID_ARG
        );
        assert_eq!(msg.add(417).read(), 1);
        assert_eq!(MesBufferHandleReset(handle, 2, 0, &mut ptr, 32, &mut size), OK);
        assert_eq!(msg.add(417).read(), 2);
        assert_eq!(msg.add(448).cast::<usize>().read_unaligned(), 0);
        assert_eq!(
            msg.add(464).cast::<usize>().read_unaligned(),
            &mut ptr as *mut *mut u8 as usize
        );
        assert_eq!(MesIncrementalHandleReset(handle, 7, 0, 0, 33, 1), OK);
        assert_eq!(msg.add(400).cast::<u32>().read_unaligned(), 1);
        assert_eq!(msg.add(408).cast::<usize>().read_unaligned(), 7);
        assert_eq!(msg.add(417).read(), 0);
        assert_eq!(msg.add(440).cast::<usize>().read_unaligned(), 33);
        assert_eq!(msg.add(464).cast::<[usize; 2]>().read_unaligned(), [0; 2]);
        assert_eq!(MesHandleFree(handle), OK);
        assert_eq!(MesHandleFree(handle), INVALID_ARG);
        assert_eq!(MesBufferHandleReset(handle, 1, 0, &mut ptr, 32, &mut size), INVALID_ARG);
        assert_eq!(MesDecodeBufferHandleCreate(ptr, 32, out), OK);
        assert_eq!(MesHandleFree(out.read_unaligned()), OK);
        assert_eq!(MesEncodeDynBufferHandleCreate(&mut ptr, &mut size, out), OK);
        assert_eq!(MesHandleFree(out.read_unaligned()), OK);
        assert_eq!(MesEncodeIncrementalHandleCreate(0, 0, 0, out), INVALID_ARG);
        assert_eq!(MesEncodeIncrementalHandleCreate(0, 11, 22, out), OK);
        assert_eq!(MesHandleFree(out.read_unaligned()), OK);
        assert_eq!(MesDecodeIncrementalHandleCreate(0, 33, out), OK);
        assert_eq!(MesHandleFree(out.read_unaligned()), OK);
        assert_eq!(buffer, [0x55_55_55_55_55_55_55_55u64; 4]);
        assert_eq!(size, 0xaaaa_aaaa);
        assert_eq!((bytes[0], bytes[9]), (0xcc, 0xcc));
    }
}

// Value layouts and wire vectors follow Wine 12.0-rc2
// dlls/rpcrt4/tests/ndr_marshall.c and include/ndrtypes.h.
unsafe fn value_buffer(stub: *mut u8, wire: &mut [u64], skip: usize) -> usize {
    let base = wire.as_mut_ptr() as usize;
    stub.add(8)
        .cast::<[usize; 3]>()
        .write_unaligned([base + skip, base, base + std::mem::size_of_val(wire)]);
    stub.add(40).cast::<u32>().write_unaligned(skip as u32);
    stub.add(120)
        .cast::<usize>()
        .write_unaligned(NdrOleAllocate as *const () as usize);
    base
}

#[test]
fn ndr_range_validates_signed_and_unsigned_bounds_before_allocating() {
    unsafe {
        let mut storage = [0u8; 401];
        let stub = storage.as_mut_ptr().add(1);
        let mut wire = [0x55u64; 2];
        let start = value_buffer(stub, &mut wire, 1);
        let cursor = stub.add(8).cast::<usize>();
        let mut raw_fmt = [0xccu8; 11];
        let fmt = raw_fmt.as_mut_ptr().add(1);
        fmt.write(0xb7);
        let mut raw_output = [0xa5u8; 6];
        let dst = raw_output.as_mut_ptr().add(1);
        let mut raw_slot = [0xa5u8; 10];
        let slot = raw_slot.as_mut_ptr().add(1).cast::<*mut u8>();
        slot.write_unaligned(dst);
        for (ty, width, low, high, value, expected) in [
            (2, 1, -4i32 as u32, 3, 0xfe, 0xa5a5_a5fe),
            (4, 1, 240, 255, 254, 0xa5a5_a5fe),
            (6, 2, -300i32 as u32, 200, 0xff00, 0xa5a5_ff00),
            (7, 2, 64000, 65535, 65430, 0xa5a5_ff96),
            (8, 4, -9i32 as u32, 42, -1i32 as u32, 0xffff_ffff),
            (9, 4, 0xffff_ff00, u32::MAX, 0xffff_ffff, 0xffff_ffff),
            (13, 2, 1, 65535, 0xffff, 0xffff),
        ] {
            raw_output.fill(0xa5);
            cursor.write_unaligned(start + 1);
            fmt.add(1).write(ty);
            fmt.add(2).cast::<[u32; 2]>().write_unaligned([low, high]);
            ((start + width) as *mut u32).write_unaligned(value);
            assert!(NdrRangeUnmarshall(stub, slot, fmt, 0).is_null());
            assert_eq!(cursor.read_unaligned(), start + width * 2);
            assert_eq!(dst.cast::<u32>().read_unaligned(), expected);
            assert_eq!(
                (raw_output[0], raw_output[5], raw_slot[0], raw_slot[9]),
                (0xa5, 0xa5, 0xa5, 0xa5)
            );
        }
        let before = raw_output;
        cursor.write_unaligned(start + 1);
        fmt.add(1).write(8);
        fmt.add(2).cast::<[u32; 2]>().write_unaligned([0, 6]);
        ((start + 4) as *mut u32).write_unaligned(7);
        assert_eq!(
            values::range(stub as usize, slot as usize, fmt as usize, true),
            Err(1734)
        );
        assert_eq!(slot.read_unaligned(), dst);
        assert_eq!(cursor.read_unaligned(), start + 1);
        assert_eq!(raw_output, before);
        assert_eq!(stub.add(312).cast::<usize>().read_unaligned(), 0);
        fmt.add(1).write(10); // FC_FLOAT cannot be a range base.
        assert_eq!(
            values::range(stub as usize, slot as usize, fmt as usize, true),
            Err(1766)
        );
        fmt.add(1).write(8);
        ((start + 4) as *mut u32).write_unaligned(6);
        assert!(NdrRangeUnmarshall(stub, slot, fmt, 1).is_null());
        let owned = slot.read_unaligned();
        assert_ne!(owned, dst);
        assert_eq!(owned.cast::<u32>().read_unaligned(), 6);
        NdrOleFree(owned.cast());
    }
}

#[test]
fn ndr_flat_struct_and_fixed_array_share_storage_only_when_allowed() {
    unsafe {
        let mut storage = [0u8; 401];
        let stub = storage.as_mut_ptr().add(1);
        let mut wire = [u64::MAX; 3];
        let start = value_buffer(stub, &mut wire, 1);
        let cursor = stub.add(8).cast::<usize>();
        let mark = stub.add(32).cast::<usize>();
        let memory_size = stub.add(44).cast::<u32>();
        let raw = [0xff, 0x15, 3, 8, 0, 8, 8, 0x5b];
        let structure = raw.as_ptr().add(1);
        let mut data = [0xa5u8, 1, 2, 3, 4, 5, 6, 7, 8];
        let src = data.as_mut_ptr().add(1);
        NdrSimpleStructBufferSize(stub, src, structure);
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 12);
        assert!(NdrSimpleStructMarshall(stub, src, structure).is_null());
        assert_eq!(
            (mark.read_unaligned(), cursor.read_unaligned()),
            (start + 4, start + 12)
        );
        assert_eq!(wire[0].to_le_bytes(), [0xff, 0, 0, 0, 1, 2, 3, 4]);
        assert_eq!(wire[1].to_le_bytes(), [5, 6, 7, 8, 0xff, 0xff, 0xff, 0xff]);
        cursor.write_unaligned(start + 1);
        memory_size.write_unaligned(3);
        assert_eq!(NdrSimpleStructMemorySize(stub, structure), 11);
        let mut result = ptr::null_mut();
        cursor.write_unaligned(start + 1);
        assert!(NdrSimpleStructUnmarshall(stub, &mut result, structure, 0).is_null());
        assert_eq!(result as usize, start + 4);
        NdrSimpleStructFree(stub, result, structure);
        let fixed = [0x1d, 3, 8, 0, 8, 0x5b];
        let long_fixed = [0x1e, 3, 8, 0, 0, 0, 8, 0x5b];
        cursor.write_unaligned(start + 1);
        assert_eq!(NdrFixedArrayMemorySize(stub, fixed.as_ptr()), 8);
        assert_eq!(memory_size.read_unaligned(), 19);
        cursor.write_unaligned(start + 1);
        result = ptr::null_mut();
        assert!(NdrFixedArrayUnmarshall(stub, &mut result, long_fixed.as_ptr(), 1).is_null());
        assert_ne!(result as usize, start + 4);
        assert_eq!(result.cast::<[u8; 8]>().read_unaligned(), [1, 2, 3, 4, 5, 6, 7, 8]);
        NdrFixedArrayFree(stub, result, long_fixed.as_ptr());
        assert_eq!(crate::heap::size(result.cast()), Some(32));
        NdrOleFree(result.cast());
        let before = wire;
        let embedded = [0x1du8, 3, 8, 0, 0x4b, 0x5c]; // FC_PP
        assert_eq!(
            values::marshal(
                Kind::FixedArray,
                stub as usize,
                src as usize,
                embedded.as_ptr() as usize
            ),
            Err(CANNOT_SUPPORT)
        );
        let pstruct = [0x16u8, 3, 8, 0];
        assert_eq!(
            values::free(
                Kind::SimpleStruct,
                stub as usize,
                src as usize,
                pstruct.as_ptr() as usize
            ),
            Err(CANNOT_SUPPORT)
        );
        assert_eq!(wire, before);
        assert_eq!(cursor.read_unaligned(), start + 12);
        stub.add(40).cast::<u32>().write_unaligned(u32::MAX);
        assert_eq!(
            values::buffer_size(Kind::FixedArray, stub as usize, src as usize, fixed.as_ptr() as usize),
            Err(BAD_STUB_DATA)
        );
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), u32::MAX);
    }
}

#[test]
fn ndr_conformant_strings_preserve_wire_units_and_reject_invalid_variance() {
    unsafe {
        let mut storage = [0u8; 401];
        let stub = storage.as_mut_ptr().add(1);
        let mut wire = [u64::MAX; 5];
        let start = value_buffer(stub, &mut wire, 1);
        let cursor = stub.add(8).cast::<usize>();
        let wide = [0x25, 0x5c];
        let raw = [0xa5, 0x00u8, 0xd8, 0xf6, 0x00, 0, 0, 0xa5];
        let src = raw.as_ptr().add(1);
        NdrConformantStringBufferSize(stub, src, wide.as_ptr());
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 22);
        assert_eq!(stub.add(104).cast::<usize>().read_unaligned(), 3);
        assert_eq!(stub.add(112).cast::<[u32; 2]>().read_unaligned(), [0, 3]);
        assert!(NdrConformantStringMarshall(stub, src, wide.as_ptr()).is_null());
        assert_eq!(cursor.read_unaligned(), start + 22);
        assert_eq!(wire[0].to_le_bytes(), [0xff, 0, 0, 0, 3, 0, 0, 0]);
        assert_eq!(wire[1].to_le_bytes(), [0, 0, 0, 0, 3, 0, 0, 0]);
        assert_eq!(wire[2].to_le_bytes(), [0, 0xd8, 0xf6, 0, 0, 0, 0xff, 0xff]);
        cursor.write_unaligned(start + 1);
        assert_eq!(NdrConformantStringMemorySize(stub, wide.as_ptr()), 6);
        let mut result = ptr::null_mut();
        cursor.write_unaligned(start + 1);
        assert!(NdrConformantStringUnmarshall(stub, &mut result, wide.as_ptr(), 0).is_null());
        assert_eq!(result as usize, start + 16);
        cursor.write_unaligned(start + 1);
        stub.add(56).write(1);
        result = ptr::null_mut();
        assert!(NdrConformantStringUnmarshall(stub, &mut result, wide.as_ptr(), 0).is_null());
        assert_ne!(result as usize, start + 16);
        assert_eq!(result.cast::<[u16; 3]>().read_unaligned(), [0xd800, 0xf6, 0]);
        NdrOleFree(result.cast());
        cursor.write_unaligned(start + 1);
        let before = wire;
        let mut destination = [0x55u8; 10];
        let mut dst = destination.as_mut_ptr().add(1);
        for (at, replacement) in [(4, 4u32), (8, 1), (12, u32::MAX), (12, 0), (20, 1)] {
            wire.copy_from_slice(&before);
            ((start + at) as *mut u32).write_unaligned(replacement);
            assert_eq!(
                values::unmarshal(
                    Kind::ConformantString,
                    stub as usize,
                    &mut dst as *mut _ as usize,
                    wide.as_ptr() as usize,
                    false
                ),
                Err(1734)
            );
            assert_eq!(destination, [0x55; 10]);
            assert_eq!(cursor.read_unaligned(), start + 1);
        }
        wire = before;
        stub.add(24).cast::<usize>().write_unaligned(start + 21);
        assert_eq!(
            values::memory_size(Kind::ConformantString, stub as usize, wide.as_ptr() as usize),
            Err(BAD_STUB_DATA)
        );
        assert_eq!(stub.add(44).cast::<u32>().read_unaligned(), 6);
        assert_eq!(wire, before);
    }
}

#[test]
fn ndr_bounded_strings_limit_scans_and_use_declared_memory_capacity() {
    unsafe {
        let mut storage = [0u8; 401];
        let stub = storage.as_mut_ptr().add(1);
        let mut wire = [u64::MAX; 4];
        let start = value_buffer(stub, &mut wire, 0);
        let cursor = stub.add(8).cast::<usize>();
        let fixed = [0x26, 0x5c, 6, 0];
        let src = b"A\xff\0";
        NdrNonConformantStringBufferSize(stub, src.as_ptr(), fixed.as_ptr());
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 11);
        assert!(NdrNonConformantStringMarshall(stub, src.as_ptr(), fixed.as_ptr()).is_null());
        assert_eq!(wire[0].to_le_bytes(), [0, 0, 0, 0, 3, 0, 0, 0]);
        assert_eq!(wire[1].to_le_bytes(), [0x41, 0xff, 0, 0xff, 0xff, 0xff, 0xff, 0xff]);
        cursor.write_unaligned(start);
        assert_eq!(NdrNonConformantStringMemorySize(stub, fixed.as_ptr()), 6);
        let mut output = [0x55u8; 8];
        let mut result = output.as_mut_ptr().add(1);
        cursor.write_unaligned(start);
        assert!(NdrNonConformantStringUnmarshall(stub, &mut result, fixed.as_ptr(), 0).is_null());
        assert_eq!(output, [0x55, 0x41, 0xff, 0, 0x55, 0x55, 0x55, 0x55]);
        cursor.write_unaligned(start);
        result = ptr::null_mut();
        assert!(NdrNonConformantStringUnmarshall(stub, &mut result, fixed.as_ptr(), 0).is_null());
        assert_ne!(result as usize, start + 8);
        assert_eq!(result.cast::<[u8; 3]>().read_unaligned(), *src);
        NdrOleFree(result.cast());
        let before = wire;
        let unterminated = b"123456\0";
        assert_eq!(
            values::marshal(
                Kind::NonConformantString,
                stub as usize,
                unterminated.as_ptr() as usize,
                fixed.as_ptr() as usize
            ),
            Err(1734)
        );
        assert_eq!(wire, before);
        assert_eq!(cursor.read_unaligned(), start + 11);
        let sized = [0x22, 0x44, 0x40, 0, 6, 0];
        cursor.write_unaligned(start);
        assert!(NdrConformantStringMarshall(stub, src.as_ptr(), sized.as_ptr()).is_null());
        assert_eq!((start as *const [u32; 3]).read_unaligned(), [6, 0, 3]);
        cursor.write_unaligned(start);
        assert_eq!(NdrConformantStringMemorySize(stub, sized.as_ptr()), 12);
        cursor.write_unaligned(start);
        result = ptr::null_mut();
        assert!(NdrConformantStringUnmarshall(stub, &mut result, sized.as_ptr(), 0).is_null());
        assert_ne!(result as usize, start + 12);
        assert_eq!(result.cast::<[u8; 3]>().read_unaligned(), *src);
        NdrOleFree(result.cast());
    }
}

#[test]
fn ndr_array_wire_alignment_and_short_read_preserve_caller_storage() {
    unsafe {
        let input: [u8; 25] = std::array::from_fn(|i| (137 * i + 21) as u8);
        let src = input.as_ptr().add(1);
        for (fc, width) in [(1u8, 1usize), (6, 2), (8, 4), (11, 8)] {
            for skip in 0..8 {
                for count in [0usize, 3] {
                    let mut raw = [0u8; 401];
                    let stub = raw.as_mut_ptr().add(1);
                    let mut wire = [u64::MAX; 6];
                    let start = value_buffer(stub, &mut wire, skip);
                    let fmt = [
                        0x1b,
                        (width - 1) as u8,
                        width as u8,
                        0,
                        0x40,
                        0,
                        count as u8,
                        0,
                        fc,
                        0x5b,
                    ];
                    let prefix = skip.next_multiple_of(4);
                    let body = (prefix + 4).next_multiple_of(width);
                    let end = body + count * width;
                    NdrConformantArrayBufferSize(stub, src, fmt.as_ptr());
                    assert_eq!(stub.add(40).cast::<u32>().read_unaligned() as usize, end);
                    assert!(NdrConformantArrayMarshall(stub, src, fmt.as_ptr()).is_null());
                    let cursor = stub.add(8).cast::<usize>();
                    assert_eq!(cursor.read_unaligned(), start + end);
                    assert_eq!(((start + prefix) as *const u32).read_unaligned() as usize, count);
                    let bytes = std::slice::from_raw_parts(start as *const u8, 48);
                    assert!(bytes[..skip].iter().all(|&v| v == 0xff));
                    assert!(bytes[skip..prefix].iter().all(|&v| v == 0));
                    assert!(bytes[prefix + 4..body].iter().all(|&v| v == 0));
                    assert_eq!(&bytes[body..end], &input[1..1 + count * width]);
                    assert!(bytes[end..].iter().all(|&v| v == 0xff));

                    let mut dest = [0x55u8; 26];
                    let mut out = dest.as_mut_ptr().add(1);
                    let limit = stub.add(24).cast::<usize>();
                    cursor.write_unaligned(start + skip);
                    limit.write_unaligned(start + end - 1);
                    assert_eq!(
                        values::unmarshal(
                            Kind::ConformantArray,
                            stub as usize,
                            &mut out as *mut _ as usize,
                            fmt.as_ptr() as usize,
                            false
                        ),
                        Err(BAD_STUB_DATA)
                    );
                    assert_eq!(cursor.read_unaligned(), start + skip);
                    assert_eq!(out, dest.as_mut_ptr().add(1));
                    assert_eq!(dest, [0x55; 26]);
                    limit.write_unaligned(start + end);
                    assert!(NdrConformantArrayUnmarshall(stub, &mut out, fmt.as_ptr(), 0).is_null());
                    assert_eq!(cursor.read_unaligned(), start + end);
                    assert_eq!(dest[0], 0x55);
                    assert_eq!(&dest[1..1 + count * width], &input[1..1 + count * width]);
                    assert!(dest[1 + count * width..].iter().all(|&v| v == 0x55));
                }
            }
        }
    }
}

#[test]
fn ndr_scalar_arrays_honor_constant_stack_and_dereferenced_correlations() {
    unsafe {
        let mut storage = [0u8; 401];
        let stub = storage.as_mut_ptr().add(1);
        let mut wire = [u64::MAX; 8];
        let start = value_buffer(stub, &mut wire, 1);
        let cursor = stub.add(8).cast::<usize>();
        let count = stub.add(104).cast::<usize>();
        let data = [0x01020304u32, 0xaabbccdd, 0x80000000, 0x12345678];
        let src = data.as_ptr().cast::<u8>();
        let constant = [0x1b, 3, 4, 0, 0x40, 0, 4, 0, 8, 0x5b];
        NdrConformantArrayBufferSize(stub, src, constant.as_ptr());
        assert_eq!(count.read_unaligned(), 4);
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 24);
        assert!(NdrConformantArrayMarshall(stub, src, constant.as_ptr()).is_null());
        assert_eq!(wire[0].to_le_bytes(), [0xff, 0, 0, 0, 4, 0, 0, 0]);
        assert_eq!(((start + 8) as *const [u32; 4]).read_unaligned(), data);
        cursor.write_unaligned(start + 1);
        assert_eq!(NdrConformantArrayMemorySize(stub, constant.as_ptr()), 16);
        cursor.write_unaligned(start + 1);
        let mut result = ptr::null_mut();
        assert!(NdrConformantArrayUnmarshall(stub, &mut result, constant.as_ptr(), 0).is_null());
        assert_eq!(result as usize, start + 8);
        let used = 2u32;
        let mut stack_bytes = [0xa5u8; 18];
        let stack = stack_bytes.as_mut_ptr().add(1);
        stack.cast::<u32>().write_unaligned(3);
        stack.add(8).cast::<*const u32>().write_unaligned(&used);
        stub.add(136).cast::<*mut u8>().write_unaligned(stack);
        stub.add(96).write(2); // 6-byte /robust correlation descriptors
        let varying = [0x1c, 3, 4, 0, 0x29, 0x57, 0, 0, 0, 0, 0x29, 0x54, 8, 0, 0, 0, 8, 0x5b];
        cursor.write_unaligned(start);
        stub.add(40).cast::<u32>().write_unaligned(0);
        NdrConformantVaryingArrayBufferSize(stub, src, varying.as_ptr());
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 20);
        assert!(NdrConformantVaryingArrayMarshall(stub, src, varying.as_ptr()).is_null());
        assert_eq!((start as *const [u32; 5]).read_unaligned(), [4, 0, 2, data[0], data[1]]);
        cursor.write_unaligned(start);
        assert_eq!(NdrConformantVaryingArrayMemorySize(stub, varying.as_ptr()), 32);
        cursor.write_unaligned(start);
        result = ptr::null_mut();
        assert!(NdrConformantVaryingArrayUnmarshall(stub, &mut result, varying.as_ptr(), 0).is_null());
        assert_ne!(result as usize, start + 12);
        assert_eq!(result.cast::<[u32; 4]>().read_unaligned(), [data[0], data[1], 0, 0]);
        NdrConformantVaryingArrayFree(stub, result, varying.as_ptr());
        NdrOleFree(result.cast());
        let before = wire;
        stack.cast::<u32>().write_unaligned(0);
        assert_eq!(
            values::marshal(
                Kind::ConformantVaryingArray,
                stub as usize,
                src as usize,
                varying.as_ptr() as usize
            ),
            Err(1734)
        );
        assert_eq!(cursor.read_unaligned(), start + 20);
        assert_eq!(wire, before);
        stack.cast::<u32>().write_unaligned(u32::MAX);
        assert_eq!(
            values::buffer_size(
                Kind::ConformantVaryingArray,
                stub as usize,
                src as usize,
                varying.as_ptr() as usize
            ),
            Err(1734)
        );
        let mut callback = varying;
        callback[5] = 0x59;
        assert_eq!(
            values::marshal(
                Kind::ConformantVaryingArray,
                stub as usize,
                src as usize,
                callback.as_ptr() as usize
            ),
            Err(CANNOT_SUPPORT)
        );
        assert_eq!(wire, before);
    }
}

#[test]
fn ndr_varying_array_preserves_outside_elements_and_rejects_overflow() {
    unsafe {
        let mut storage = [0u8; 401];
        let stub = storage.as_mut_ptr().add(1);
        let mut wire = [u64::MAX; 4];
        let start = value_buffer(stub, &mut wire, 0);
        let cursor = stub.add(8).cast::<usize>();
        let fmt = [0x1f, 1, 8, 0, 4, 0, 2, 0, 0x40, 0, 2, 0, 7, 0x5b];
        let data = [0xff01u16, 0x2a, 0xabcd, 0xef01];
        let src = data.as_ptr().cast::<u8>();
        NdrVaryingArrayBufferSize(stub, src, fmt.as_ptr());
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 12);
        assert!(NdrVaryingArrayMarshall(stub, src, fmt.as_ptr()).is_null());
        assert_eq!(wire[0].to_le_bytes(), [0, 0, 0, 0, 2, 0, 0, 0]);
        assert_eq!(wire[1].to_le_bytes(), [1, 0xff, 0x2a, 0, 0xff, 0xff, 0xff, 0xff]);
        cursor.write_unaligned(start);
        assert_eq!(NdrVaryingArrayMemorySize(stub, fmt.as_ptr()), 8);
        (start as *mut u32).write_unaligned(1);
        cursor.write_unaligned(start);
        let mut dst = [0x5555u16; 4];
        let mut result = dst.as_mut_ptr().cast::<u8>();
        assert!(NdrVaryingArrayUnmarshall(stub, &mut result, fmt.as_ptr(), 0).is_null());
        assert_eq!(dst, [0x5555, data[0], data[1], 0x5555]);
        assert_eq!(stub.add(112).cast::<[u32; 2]>().read_unaligned(), [1, 2]);
        cursor.write_unaligned(start);
        (start as *mut u32).write_unaligned(u32::MAX);
        assert_eq!(
            values::unmarshal(
                Kind::VaryingArray,
                stub as usize,
                &mut result as *mut _ as usize,
                fmt.as_ptr() as usize,
                false
            ),
            Err(1734)
        );
        assert_eq!(cursor.read_unaligned(), start);
        assert_eq!(dst, [0x5555, data[0], data[1], 0x5555]);
    }
}

#[test]
fn ndr_correlation_and_proxy_metadata_use_exact_win64_field_offsets() {
    unsafe {
        let mut raw = [0xacu8; 402];
        let stub = raw.as_mut_ptr().add(1);
        let mut cache = [0x55u8; 256];
        let mut table = [0xccu8; 65];
        let header = table.as_mut_ptr().add(1);
        let mut iid = [1u8; 16];
        stub.add(96).write(0);
        stub.add(192).cast::<u32>().write_unaligned(0xa55a_0212);
        NdrCorrelationInitialize(stub, cache.as_mut_ptr(), 256, 0);
        assert_eq!(stub.add(96).read(), 2);
        assert_eq!(stub.add(192).cast::<u32>().read_unaligned(), 0xa55a_0232);
        assert_eq!(stub.add(296).cast::<*mut u8>().read_unaligned(), cache.as_mut_ptr());
        stub.add(96).write(1);
        NdrCorrelationInitialize(stub, cache.as_mut_ptr(), 256, 0);
        assert_eq!(stub.add(96).read(), 1);
        assert_eq!(cache, [0x55; 256]);
        assert_eq!((raw[0], raw[401]), (0xac, 0xac));

        header.cast::<*const u8>().write_unaligned(iid.as_ptr());
        stub.cast::<*mut u8>().write_unaligned(header.add(32));
        stub.add(8).cast::<u32>().write_unaligned(3);
        assert_eq!(CStdStubBuffer_CountRefs(stub), 3);
        assert_eq!(NdrDllCanUnloadNow(stub), 1);
        stub.add(8).cast::<u32>().write_unaligned(0);
        assert_eq!(NdrDllCanUnloadNow(stub), 0);
        assert_eq!(NdrDllCanUnloadNow(ptr::null()), 0x8000_4003u32 as i32);
        let other = iid;
        assert_eq!(CStdStubBuffer_IsIIDSupported(stub, other.as_ptr()), stub);
        iid[15] = 2;
        assert_eq!(iid[15], 2);
        assert!(CStdStubBuffer_IsIIDSupported(stub, other.as_ptr()).is_null());
        assert!(CStdStubBuffer_IsIIDSupported(stub, ptr::null()).is_null());
        assert_eq!(CStdStubBuffer_CountRefs(stub), 0);
    }
}

#[test]
fn ndr_unique_and_ref_pointer_alignment_ownership_and_nulls() {
    unsafe {
        let mut storage = [0u8; 401];
        let stub = storage.as_mut_ptr().add(1);
        let mut wire = [u64::MAX; 6];
        let start = value_buffer(stub, &mut wire, 1);
        let cursor = stub.add(8).cast::<usize>();
        let mem_size = stub.add(44).cast::<u32>();
        let size = stub.add(40).cast::<u32>();
        let count = stub.add(98).cast::<u16>();
        stub.add(128)
            .cast::<usize>()
            .write_unaligned(NdrOleFree as *const () as usize);
        let unique = [0x12, 8, 11, 0x5c]; // FC_UP, FC_SIMPLE_POINTER, FC_HYPER
        let reference = [0x11, 8, 11, 0x5c];
        let source = 0x0123_4567_89ab_cdefu64;
        let src = (&source as *const u64).cast::<u8>();
        NdrPointerBufferSize(stub, src, unique.as_ptr());
        assert_eq!(size.read_unaligned(), 16);
        assert!(NdrPointerMarshall(stub, src, unique.as_ptr()).is_null());
        assert_eq!(wire[0], 0x0002_0000_0000_00ff);
        assert_eq!(wire[1], source);
        assert_eq!(cursor.read_unaligned(), start + 16);
        assert_eq!(count.read_unaligned(), 1);
        assert!(NdrPointerMarshall(stub, ptr::null(), unique.as_ptr()).is_null());
        assert_eq!(wire[2], 0xffff_ffff_0000_0000);
        assert_eq!(count.read_unaligned(), 1);
        assert!(NdrPointerMarshall(stub, src, unique.as_ptr()).is_null());
        assert_eq!(wire[2], 0x0002_0004_0000_0000);
        assert_eq!(wire[3], source);
        cursor.write_unaligned(start + 1);
        mem_size.write_unaligned(5);
        assert_eq!(NdrPointerMemorySize(stub, unique.as_ptr()), 16);
        assert_eq!(NdrPointerMemorySize(stub, unique.as_ptr()), 16);
        assert_eq!(NdrPointerMemorySize(stub, unique.as_ptr()), 24);
        assert_eq!(cursor.read_unaligned(), start + 32);
        let mut result = ptr::null_mut();
        cursor.write_unaligned(start + 1);
        assert!(NdrPointerUnmarshall(stub, &mut result, unique.as_ptr(), 1).is_null());
        assert_eq!(result as usize, start + 8);
        NdrPointerFree(stub, result, unique.as_ptr()); // server borrow
        assert!(NdrPointerUnmarshall(stub, &mut result, unique.as_ptr(), 0).is_null());
        assert!(result.is_null());
        stub.add(56).write(1); // client, no supplied memory
        assert!(NdrPointerUnmarshall(stub, &mut result, unique.as_ptr(), 0).is_null());
        assert_ne!(result as usize, start + 24);
        assert_eq!(result.cast::<u64>().read_unaligned(), source);
        assert_eq!(crate::heap::size(result.cast()), Some(32));
        NdrPointerFree(stub, result, unique.as_ptr());
        assert_eq!(crate::heap::size(result.cast()), None);
        let mut existing = [0u8; 10];
        result = existing.as_mut_ptr().add(1);
        cursor.write_unaligned(start + 8);
        assert!(NdrPointerUnmarshall(stub, &mut result, reference.as_ptr(), 1).is_null());
        assert_eq!(result, existing.as_mut_ptr().add(1));
        assert_eq!(result.cast::<u64>().read_unaligned(), source);
        let stack_ref = [0x11, 0x0c, 11, 0x5c];
        NdrPointerFree(stub, result, stack_ref.as_ptr());
        result = ptr::null_mut();
        let previous = wire;
        assert_eq!(
            pointers::unmarshal(
                stub as usize,
                &mut result as *mut _ as usize,
                reference.as_ptr() as usize
            ),
            Err(1780)
        );
        assert_eq!(
            pointers::marshal(stub as usize, 0, reference.as_ptr() as usize),
            Err(1780)
        );
        assert_eq!(
            pointers::buffer_size(stub as usize, 0, reference.as_ptr() as usize),
            Err(1780)
        );
        assert_eq!(wire, previous);
        assert_eq!(cursor.read_unaligned(), start + 16);
        cursor.write_unaligned(start + 42);
        assert_eq!(
            pointers::marshal(stub as usize, src as usize, unique.as_ptr() as usize),
            Err(BAD_STUB_DATA)
        );
        assert_eq!(
            pointers::unmarshal(stub as usize, &mut result as *mut _ as usize, unique.as_ptr() as usize),
            Err(BAD_STUB_DATA)
        );
        assert_eq!(cursor.read_unaligned(), start + 42);
        assert_eq!(count.read_unaligned(), 2);
        assert_eq!(wire, previous);
        assert!(result.is_null());
    }
}

#[test]
fn ndr_full_pointer_aliases_only_consume_one_referent_and_free_once() {
    unsafe {
        let mut storage = [0u8; 401];
        let stub = storage.as_mut_ptr().add(1);
        let mut wire = [u64::MAX; 8];
        let start = value_buffer(stub, &mut wire, 0);
        let cursor = stub.add(8).cast::<usize>();
        let table_slot = stub.add(176).cast::<*mut u8>();
        stub.add(128)
            .cast::<usize>()
            .write_unaligned(NdrOleFree as *const () as usize);
        let fmt = [0x14, 0, 2, 0, 0x22, 0x5c]; // relative offset to FC_C_CSTRING
        let src = b"abc\0";
        let client = NdrFullPointerXlatInit(2, 1);
        table_slot.write_unaligned(client);
        NdrPointerBufferSize(stub, src.as_ptr(), fmt.as_ptr());
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 20);
        // Failed first attempts must not consume the sent phase.
        stub.add(24).cast::<usize>().write_unaligned(start + 19);
        assert_eq!(
            pointers::marshal(stub as usize, src.as_ptr() as usize, fmt.as_ptr() as usize),
            Err(BAD_STUB_DATA)
        );
        assert_eq!(cursor.read_unaligned(), start);
        assert_eq!(wire, [u64::MAX; 8]);
        stub.add(24).cast::<usize>().write_unaligned(start + 64);
        assert!(NdrPointerMarshall(stub, src.as_ptr(), fmt.as_ptr()).is_null());
        assert!(NdrPointerMarshall(stub, src.as_ptr(), fmt.as_ptr()).is_null());
        assert!(NdrPointerMarshall(stub, ptr::null(), fmt.as_ptr()).is_null());
        assert_eq!(cursor.read_unaligned(), start + 28);
        assert_eq!(
            (start as *const [u32; 7]).read_unaligned(),
            [1, 4, 0, 4, 0x0063_6261, 1, 0]
        );
        NdrFullPointerXlatFree(client);

        let reader = NdrFullPointerXlatInit(1, 2);
        table_slot.write_unaligned(reader);
        cursor.write_unaligned(start);
        assert_eq!(NdrPointerMemorySize(stub, fmt.as_ptr()), 4);
        assert_eq!(NdrPointerMemorySize(stub, fmt.as_ptr()), 8);
        assert_eq!(NdrPointerMemorySize(stub, fmt.as_ptr()), 8);
        assert_eq!(cursor.read_unaligned(), start + 28);
        let mut first = ptr::null_mut();
        let mut second = ptr::null_mut();
        cursor.write_unaligned(start);
        stub.add(56).write(1);
        assert!(NdrPointerUnmarshall(stub, &mut first, fmt.as_ptr(), 0).is_null());
        assert_eq!(first.cast::<[u8; 4]>().read_unaligned(), *src);
        assert_eq!(crate::heap::size(first.cast()), Some(32));
        assert!(NdrPointerUnmarshall(stub, &mut second, fmt.as_ptr(), 0).is_null());
        assert_eq!(first, second);
        assert_eq!(cursor.read_unaligned(), start + 24);
        assert!(NdrPointerUnmarshall(stub, &mut second, fmt.as_ptr(), 0).is_null());
        assert!(second.is_null());
        NdrPointerFree(stub, first, fmt.as_ptr());
        assert_eq!(crate::heap::size(first.cast()), None);
        NdrPointerFree(stub, first, fmt.as_ptr());
        NdrFullPointerXlatFree(reader);
    }
}

#[test]
fn ndr_conformant_record_correlates_its_tail_and_rejects_forged_counts() {
    unsafe {
        let mut storage = [0u8; 401];
        let stub = storage.as_mut_ptr().add(1);
        let mut wire = [u64::MAX; 5];
        let start = value_buffer(stub, &mut wire, 0);
        let cursor = stub.add(8).cast::<usize>();
        let format = [
            0x17, 3, 4, 0, 4, 0, 9, 0x5b, // FC_CSTRUCT, count field, FC_END
            0x1b, 1, 2, 0, 9, 0, 0xfc, 0xff, 7, 0x5b, // count at tail - 4
        ];
        let mut input = [0x55u8, 3, 0, 0, 0, 0x12, 0, 0x34, 0, 0x56, 0, 0x55];
        let src = input.as_mut_ptr().add(1);
        NdrConformantStructBufferSize(stub, src, format.as_ptr());
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 14);
        assert!(NdrConformantStructMarshall(stub, src, format.as_ptr()).is_null());
        assert_eq!(wire[0].to_le_bytes(), [3, 0, 0, 0, 3, 0, 0, 0]);
        assert_eq!(wire[1].to_le_bytes(), [0x12, 0, 0x34, 0, 0x56, 0, 0xff, 0xff]);
        assert_eq!(stub.add(32).cast::<usize>().read_unaligned(), start + 4);
        cursor.write_unaligned(start);
        assert_eq!(NdrConformantStructMemorySize(stub, format.as_ptr()), 10);
        let mut dst = ptr::null_mut();
        cursor.write_unaligned(start);
        assert!(NdrConformantStructUnmarshall(stub, &mut dst, format.as_ptr(), 0).is_null());
        assert_eq!(dst as usize, start + 4);
        assert_eq!(
            dst.cast::<[u8; 10]>().read_unaligned(),
            src.cast::<[u8; 10]>().read_unaligned()
        );
        NdrConformantStructFree(stub, dst, format.as_ptr());
        cursor.write_unaligned(start);
        ((start + 4) as *mut u32).write_unaligned(4);
        assert_eq!(
            values::memory_size(Kind::ConformantStruct, stub as usize, format.as_ptr() as usize),
            Err(1734)
        );
        assert_eq!(cursor.read_unaligned(), start);
        assert_eq!(stub.add(44).cast::<u32>().read_unaligned(), 10);
        let mut bad_fmt = format;
        bad_fmt[0] = 0x18; // FC_CPSTRUCT has an embedded pointer layout.
        assert_eq!(
            values::marshal(
                Kind::ConformantStruct,
                stub as usize,
                src as usize,
                bad_fmt.as_ptr() as usize
            ),
            Err(CANNOT_SUPPORT)
        );
        assert_eq!((input[0], input[11]), (0x55, 0x55));
    }
}

#[test]
fn ndr_varying_record_splits_conformance_and_variance_and_supports_text_tails() {
    unsafe {
        let mut storage = [0u8; 401];
        let stub = storage.as_mut_ptr().add(1);
        let mut wire = [u64::MAX; 6];
        let start = value_buffer(stub, &mut wire, 1);
        let cursor = stub.add(8).cast::<usize>();
        let fmt = [
            0x19, 3, 8, 0, 6, 0, 9, 9, 0x5c, 0x5b, 0x1c, 0, 1, 0, 9, 0, 0xf8, 0xff, 9, 0, 0xfc, 0xff, 1, 0x5b,
        ];
        let mut input = [5u8, 0, 0, 0, 2, 0, 0, 0, 0xaa, 0xbb, 3, 4, 5];
        NdrConformantVaryingStructBufferSize(stub, input.as_ptr(), fmt.as_ptr());
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 26);
        assert!(NdrConformantVaryingStructMarshall(stub, input.as_ptr(), fmt.as_ptr()).is_null());
        assert_eq!(wire[0].to_le_bytes(), [0xff, 0, 0, 0, 5, 0, 0, 0]);
        assert_eq!(wire[1].to_le_bytes(), [5, 0, 0, 0, 2, 0, 0, 0]);
        assert_eq!(wire[2].to_le_bytes(), [0, 0, 0, 0, 2, 0, 0, 0]);
        assert_eq!(wire[3].to_le_bytes(), [0xaa, 0xbb, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
        cursor.write_unaligned(start + 1);
        assert_eq!(NdrConformantVaryingStructMemorySize(stub, fmt.as_ptr()), 13);
        cursor.write_unaligned(start + 1);
        let mut result = ptr::null_mut();
        assert!(NdrConformantVaryingStructUnmarshall(stub, &mut result, fmt.as_ptr(), 0).is_null());
        assert_ne!(result as usize, start + 8);
        assert_eq!(
            result.cast::<[u8; 13]>().read_unaligned(),
            [5, 0, 0, 0, 2, 0, 0, 0, 0xaa, 0xbb, 0, 0, 0]
        );
        NdrConformantVaryingStructFree(stub, result, fmt.as_ptr());
        NdrOleFree(result.cast());
        // A string may use a backwards relative format offset. The first
        // structure field declares capacity, independent of the text length.
        let text_layout = [0x22, 0x44, 9, 0, 0xfc, 0xff, 0x19, 3, 4, 0, 0xf6, 0xff, 9, 0x5b];
        let text_fmt = text_layout.as_ptr().add(6);
        cursor.write_unaligned(start);
        input[..9].copy_from_slice(&[5, 0, 0, 0, b'a', b'b', 0, 0x33, 0x44]);
        assert!(NdrConformantVaryingStructMarshall(stub, input.as_ptr(), text_fmt).is_null());
        assert_eq!((start as *const [u32; 4]).read_unaligned(), [5, 5, 0, 3]);
        assert_eq!(cursor.read_unaligned(), start + 19);
        cursor.write_unaligned(start);
        let mut output = [0x55u8; 10];
        result = output.as_mut_ptr().add(1);
        assert!(NdrConformantVaryingStructUnmarshall(stub, &mut result, text_fmt, 0).is_null());
        assert_eq!(output, [0x55, 5, 0, 0, 0, b'a', b'b', 0, 0x55, 0x55]);
        cursor.write_unaligned(start);
        ((start + 18) as *mut u8).write(1);
        assert_eq!(
            values::memory_size(Kind::ConformantVaryingStruct, stub as usize, text_fmt as usize),
            Err(1734)
        );
        assert_eq!(cursor.read_unaligned(), start);
    }
}

#[test]
fn ndr_encapsulated_union_sizes_the_selected_arm_and_rejects_unknown_tags() {
    unsafe {
        let mut storage = [0u8; 401];
        let stub = storage.as_mut_ptr().add(1);
        let mut wire = [u64::MAX; 6];
        let start = value_buffer(stub, &mut wire, 1);
        let cursor = stub.add(8).cast::<usize>();
        let fmt = [
            0x2a, 0x88, 8, 0, 2, 0, // encapsulated long discriminator, arm offset 8
            7, 0, 0, 0, 6, 0x80, // short
            9, 0, 0, 0, 11, 0x80, // hyper
            0xff, 0xff, // no default
        ];
        let mut input = [0xa5u8; 17];
        let src = input.as_mut_ptr().add(1);
        src.cast::<u32>().write_unaligned(7);
        src.add(8).cast::<u16>().write_unaligned(0x1234);
        NdrEncapsulatedUnionBufferSize(stub, src, fmt.as_ptr());
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 14);
        assert!(NdrEncapsulatedUnionMarshall(stub, src, fmt.as_ptr()).is_null());
        assert_eq!(wire[0], 0xff);
        assert_eq!(wire[1].to_le_bytes(), [7, 0, 0, 0, 0x34, 0x12, 0xff, 0xff]);
        assert_eq!(cursor.read_unaligned(), start + 14);
        cursor.write_unaligned(start + 1);
        stub.add(44).cast::<u32>().write_unaligned(8);
        assert_eq!(NdrEncapsulatedUnionMemorySize(stub, fmt.as_ptr()), 16);
        assert_eq!(stub.add(44).cast::<u32>().read_unaligned(), 24);
        assert_eq!(cursor.read_unaligned(), start + 14);
        cursor.write_unaligned(start + 1);
        let mut result = ptr::null_mut();
        assert!(NdrEncapsulatedUnionUnmarshall(stub, &mut result, fmt.as_ptr(), 0).is_null());
        assert_eq!(result.cast::<[u64; 2]>().read_unaligned(), [7, 0x1234]);
        NdrEncapsulatedUnionFree(stub, result, fmt.as_ptr());
        assert_eq!(crate::heap::size(result.cast()), Some(40));
        NdrOleFree(result.cast());
        src.cast::<u32>().write_unaligned(9);
        src.add(8).cast::<u64>().write_unaligned(0x0123_4567_89ab_cdef);
        assert!(NdrEncapsulatedUnionMarshall(stub, src, fmt.as_ptr()).is_null());
        assert_eq!(cursor.read_unaligned(), start + 32);
        assert_eq!(wire[2], 9);
        assert_eq!(wire[3], 0x0123_4567_89ab_cdef);
        let previous = wire;
        src.cast::<u32>().write_unaligned(10);
        let form = unions::Form::Encapsulated;
        assert_eq!(
            unions::marshal(form, stub as usize, src as usize, fmt.as_ptr() as usize),
            Err(1733)
        );
        assert_eq!(wire, previous);
        assert_eq!(cursor.read_unaligned(), start + 32);
        ((start + 32) as *mut u32).write_unaligned(10);
        result = src;
        assert_eq!(
            unions::unmarshal(
                form,
                stub as usize,
                &mut result as *mut _ as usize,
                fmt.as_ptr() as usize,
                false
            ),
            Err(1733)
        );
        assert_eq!(cursor.read_unaligned(), start + 32);
        assert_eq!(src.cast::<u32>().read_unaligned(), 10);
    }
}

#[test]
fn ndr_external_union_uses_stack_tag_relative_arm_and_empty_default() {
    unsafe {
        let mut storage = [0u8; 401];
        let stub = storage.as_mut_ptr().add(1);
        let mut wire = [u64::MAX; 5];
        let start = value_buffer(stub, &mut wire, 0);
        let cursor = stub.add(8).cast::<usize>();
        let mut stack = [0xa5u8; 5];
        let switch = stack.as_mut_ptr().add(1).cast::<u32>();
        switch.write_unaligned(3);
        stub.add(136).cast::<*mut u32>().write_unaligned(switch);
        let mut fmt = [
            0x2b, 9, 0x29, 0, 0, 0, 2, 0, // external ULONG switch at StackTop + 0
            8, 0, 2, 0, 3, 0, 0, 0, 10, 0, // forward offset to FC_STRUCT
            5, 0, 0, 0, 0xb8, 0x80, // signed FC_INT3264
            0, 0, // default is empty
            0x15, 1, 4, 0, 6, 6, 0x5b,
        ];
        let mut raw = [0x55u8; 9];
        let memory = raw.as_mut_ptr().add(1);
        memory.cast::<u32>().write_unaligned(0xabcd_1234);
        NdrNonEncapsulatedUnionBufferSize(stub, memory, fmt.as_ptr());
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 8);
        assert_eq!(stub.add(104).cast::<usize>().read_unaligned(), 3);
        assert!(NdrNonEncapsulatedUnionMarshall(stub, memory, fmt.as_ptr()).is_null());
        assert_eq!(wire[0], 0xabcd_1234_0000_0003);
        cursor.write_unaligned(start);
        assert_eq!(NdrNonEncapsulatedUnionMemorySize(stub, fmt.as_ptr()), 8);
        let mut output = [0x88u8; 10];
        let mut dst = output.as_mut_ptr().add(1);
        cursor.write_unaligned(start);
        assert!(NdrNonEncapsulatedUnionUnmarshall(stub, &mut dst, fmt.as_ptr(), 0).is_null());
        assert_eq!(output, [0x88, 0x34, 0x12, 0xcd, 0xab, 0x88, 0x88, 0x88, 0x88, 0x88]);
        NdrNonEncapsulatedUnionFree(stub, dst, fmt.as_ptr());
        switch.write_unaligned(5);
        assert!(NdrNonEncapsulatedUnionMarshall(stub, memory, fmt.as_ptr()).is_null());
        assert_eq!(wire[1], 0xabcd_1234_0000_0005);
        cursor.write_unaligned(start + 8);
        assert!(NdrNonEncapsulatedUnionUnmarshall(stub, &mut dst, fmt.as_ptr(), 0).is_null());
        assert_eq!(dst.cast::<u64>().read_unaligned(), 0xffff_ffff_abcd_1234);
        switch.write_unaligned(6);
        assert!(NdrNonEncapsulatedUnionMarshall(stub, memory, fmt.as_ptr()).is_null());
        assert_eq!(cursor.read_unaligned(), start + 20);
        assert_eq!(wire[2], 0xffff_ffff_0000_0006);
        switch.write_unaligned(3);
        let form = unions::Form::NonEncapsulated;
        fmt[26] = 0x16; // pointer-bearing arm
        assert_eq!(
            unions::marshal(form, stub as usize, memory as usize, fmt.as_ptr() as usize),
            Err(CANNOT_SUPPORT)
        );
        fmt[26] = 0x15;
        fmt[8] = 2; // insufficient union storage
        assert_eq!(
            unions::marshal(form, stub as usize, memory as usize, fmt.as_ptr() as usize),
            Err(BAD_STUB_DATA)
        );
        assert_eq!(cursor.read_unaligned(), start + 20);
    }
}

#[test]
fn ndr_complex_record_aligns_relative_to_unaligned_memory_and_omits_native_padding() {
    unsafe {
        let mut storage = [0u8; 401];
        let stub = storage.as_mut_ptr().add(1);
        let mut wire = [u64::MAX; 8];
        let start = value_buffer(stub, &mut wire, 1);
        let cursor = stub.add(8).cast::<usize>();
        let fmt = [0x1a, 7, 40, 0, 0, 0, 0, 0, 8, 0x39, 11, 13, 0x40, 0xb8, 0xb9, 0x5b];
        let mut input = [0xa5u8; 42];
        let src = input.as_mut_ptr().add(1);
        src.cast::<u32>().write_unaligned(0xdead_beef);
        src.add(8).cast::<u64>().write_unaligned(0xbade_feed_2468_ace0);
        src.add(16).cast::<u32>().write_unaligned(0x1234);
        src.add(24).cast::<u64>().write_unaligned(0x6789_abcd_8877_6655);
        src.add(32).cast::<u64>().write_unaligned(0x1234_5678_aabb_ccdd);
        NdrComplexStructBufferSize(stub, src, fmt.as_ptr());
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 30);
        assert!(NdrComplexStructMarshall(stub, src, fmt.as_ptr()).is_null());
        assert_eq!(wire[0], 0xff);
        assert_eq!(((start + 8) as *const u32).read_unaligned(), 0xdead_beef);
        assert_eq!(((start + 12) as *const u64).read_unaligned(), 0xbade_feed_2468_ace0);
        assert_eq!(((start + 20) as *const u16).read_unaligned(), 0x1234);
        assert_eq!(((start + 22) as *const u32).read_unaligned(), 0x8877_6655);
        assert_eq!(((start + 26) as *const u32).read_unaligned(), 0xaabb_ccdd);
        assert_eq!(((start + 30) as *const u16).read_unaligned(), 0xffff);
        cursor.write_unaligned(start + 1);
        assert_eq!(NdrComplexStructMemorySize(stub, fmt.as_ptr()), 40);
        assert_eq!(cursor.read_unaligned(), start + 30);
        cursor.write_unaligned(start + 1);
        let mut result = ptr::null_mut();
        assert!(NdrComplexStructUnmarshall(stub, &mut result, fmt.as_ptr(), 0).is_null());
        assert_eq!(
            result.cast::<[u64; 5]>().read_unaligned(),
            [
                0xdead_beef,
                0xbade_feed_2468_ace0,
                0x1234,
                0xffff_ffff_8877_6655,
                0xaabb_ccdd,
            ]
        );
        NdrComplexStructFree(stub, result, fmt.as_ptr());
        assert_eq!(crate::heap::size(result.cast()), Some(64));
        NdrOleFree(result.cast());
        let before = wire;
        src.add(16).cast::<u32>().write_unaligned(0x8000);
        let form = complex::Form::Struct;
        assert_eq!(
            complex::marshal(form, stub as usize, src as usize, fmt.as_ptr() as usize),
            Err(1781)
        );
        assert_eq!(wire, before);
        assert_eq!(cursor.read_unaligned(), start + 30);
        let mut bad = fmt;
        bad[6] = 2;
        assert_eq!(
            complex::marshal(form, stub as usize, src as usize, bad.as_ptr() as usize),
            Err(CANNOT_SUPPORT)
        );
        bad[6] = 0;
        bad[2] = 39;
        assert_eq!(
            complex::marshal(form, stub as usize, src as usize, bad.as_ptr() as usize),
            Err(BAD_STUB_DATA)
        );
        assert_eq!((input[0], input[41]), (0xa5, 0xa5));
    }
}

#[test]
fn ndr_complex_array_expands_enumerations_and_checks_nested_layouts() {
    unsafe {
        let mut storage = [0u8; 401];
        let stub = storage.as_mut_ptr().add(1);
        let mut wire = [u64::MAX; 8];
        let start = value_buffer(stub, &mut wire, 0);
        let cursor = stub.add(8).cast::<usize>();
        let varying = [0x21, 1, 0, 0, 0x40, 0, 3, 0, 0x40, 0, 2, 0, 13, 0x5b];
        let values = [1u32, 0x7fff, 0x8000];
        let src = values.as_ptr().cast::<u8>();
        NdrComplexArrayBufferSize(stub, src, varying.as_ptr());
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 16);
        assert!(NdrComplexArrayMarshall(stub, src, varying.as_ptr()).is_null());
        assert_eq!((start as *const [u32; 4]).read_unaligned(), [3, 0, 2, 0x7fff_0001]);
        cursor.write_unaligned(start);
        assert_eq!(NdrComplexArrayMemorySize(stub, varying.as_ptr()), 12);
        cursor.write_unaligned(start);
        let mut result = ptr::null_mut();
        assert!(NdrComplexArrayUnmarshall(stub, &mut result, varying.as_ptr(), 0).is_null());
        assert_eq!(result.cast::<[u32; 3]>().read_unaligned(), [1, 0x7fff, 0]);
        NdrComplexArrayFree(stub, result, varying.as_ptr());
        NdrOleFree(result.cast());
        // The last FC_ENUM16 fails. Neither the earlier valid element nor
        // an allocation/ownership link may become visible on that failure.
        let mut supplied = [0xa5u8; 14];
        let slot = &mut result as *mut *mut u8;
        let head = stub.add(312).cast::<usize>().read_unaligned();
        for (bad, force, initial) in [
            (0x8000u16, false, supplied.as_mut_ptr().add(1)),
            (0xffffu16, true, supplied.as_mut_ptr().add(1)),
            (0x8000u16, false, ptr::null_mut()),
        ] {
            cursor.write_unaligned(start);
            ((start + 14) as *mut u16).write_unaligned(bad);
            slot.write_unaligned(initial);
            assert_eq!(
                complex::unmarshal(
                    complex::Form::Array,
                    stub as usize,
                    slot as usize,
                    varying.as_ptr() as usize,
                    force
                ),
                Err(1781)
            );
            assert_eq!(supplied, [0xa5; 14]);
            assert_eq!(slot.read_unaligned(), initial);
            assert_eq!(cursor.read_unaligned(), start);
            assert_eq!(stub.add(312).cast::<usize>().read_unaligned(), head);
        }
        ((start + 14) as *mut u16).write_unaligned(0x7fff);
        cursor.write_unaligned(start + 16);
        let fixed = [
            0x21, 3, 2, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x4c, 0, 4, 0, 0x5b,
            0x5c, // FC_EMBEDDED_COMPLEX -> FC_STRUCT
            0x15, 3, 8, 0, 8, 8, 0x5b,
        ];
        let src = [7u32, 8, 9, 10];
        assert!(NdrComplexArrayMarshall(stub, src.as_ptr().cast(), fixed.as_ptr()).is_null());
        assert_eq!(cursor.read_unaligned(), start + 32);
        assert_eq!(((start + 16) as *const [u32; 4]).read_unaligned(), src);
        let mut out = [0x55u8; 18];
        result = out.as_mut_ptr().add(1);
        cursor.write_unaligned(start + 16);
        assert!(NdrComplexArrayUnmarshall(stub, &mut result, fixed.as_ptr(), 0).is_null());
        assert_eq!(result.cast::<[u32; 4]>().read_unaligned(), src);
        assert_eq!((out[0], out[17]), (0x55, 0x55));
        let before = out;
        cursor.write_unaligned(start);
        ((start + 4) as *mut u32).write_unaligned(2);
        let form = complex::Form::Array;
        assert_eq!(
            complex::unmarshal(
                form,
                stub as usize,
                &mut result as *mut _ as usize,
                varying.as_ptr() as usize,
                false
            ),
            Err(1734)
        );
        assert_eq!(out, before);
        assert_eq!(cursor.read_unaligned(), start);
        let mut unsupported = fixed;
        unsupported[18] = 0x16;
        assert_eq!(
            complex::free(form, stub as usize, result as usize, unsupported.as_ptr() as usize),
            Err(CANNOT_SUPPORT)
        );
    }
}

#[test]
fn ndr_dereferenced_output_uses_separate_slot_and_referent_lifetimes() {
    unsafe {
        let mut storage = [0u8; 401];
        let stub = storage.as_mut_ptr().add(1);
        let mut wire = [u64::MAX; 4];
        let start = value_buffer(stub, &mut wire, 0);
        let cursor = stub.add(8).cast::<usize>();
        stub.add(128)
            .cast::<usize>()
            .write_unaligned(NdrOleFree as *const () as usize);
        // Wine's test_nontrivial_pointer_types uses this backwards offset
        // from an [out] stack reference to the unique char descriptor.
        let raw = [0x12, 8, 2, 0x5c, 0x11, 0x14, 0xfa, 0xff];
        let fmt = raw.as_ptr().add(4);
        let mut outer = [0x55u8; 10];
        let cell = outer.as_mut_ptr().add(1).cast::<*mut u8>();
        let mut byte = 0x22u8;
        cell.write_unaligned(&mut byte);
        NdrPointerBufferSize(stub, cell.cast(), fmt);
        assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), 5);
        assert!(NdrPointerMarshall(stub, cell.cast(), fmt).is_null());
        assert_eq!(wire[0].to_le_bytes(), [0, 0, 2, 0, 0x22, 0xff, 0xff, 0xff]);
        cursor.write_unaligned(start);
        assert_eq!(NdrPointerMemorySize(stub, fmt), 9);
        stub.add(56).write(1);
        cursor.write_unaligned(start);
        cell.write_unaligned(ptr::null_mut());
        let mut output = cell.cast::<u8>();
        assert!(NdrPointerUnmarshall(stub, &mut output, fmt, 1).is_null());
        assert_eq!(output, cell.cast());
        let owned = cell.read_unaligned();
        assert_ne!(owned as usize, start + 4);
        assert_eq!(owned.read(), byte);
        assert_eq!(crate::heap::size(owned.cast()), Some(32));
        NdrPointerFree(stub, output, fmt);
        assert_eq!(crate::heap::size(owned.cast()), None);
        assert_eq!((outer[0], outer[9]), (0x55, 0x55));
        stub.add(56).write(0);
        cursor.write_unaligned(start);
        output = ptr::null_mut();
        assert!(NdrPointerUnmarshall(stub, &mut output, fmt, 0).is_null());
        assert_eq!(crate::heap::size(output.cast()), Some(32));
        assert_eq!(output.cast::<usize>().read_unaligned(), start + 4);
        NdrPointerFree(stub, output, fmt);
        assert_eq!(crate::heap::size(output.cast()), Some(32));
        NdrOleFree(output.cast());
        cursor.write_unaligned(start);
        let mut dynamic = raw;
        dynamic[5] = 0x10;
        output = ptr::null_mut();
        let dynamic_fmt = dynamic.as_ptr().add(4);
        assert!(NdrPointerUnmarshall(stub, &mut output, dynamic_fmt, 0).is_null());
        assert_eq!(output.cast::<usize>().read_unaligned(), start + 4);
        NdrPointerFree(stub, output, dynamic_fmt);
        assert_eq!(crate::heap::size(output.cast()), None);
        cursor.write_unaligned(start);
        stub.add(24).cast::<usize>().write_unaligned(start + 4);
        let head = stub.add(312).cast::<usize>().read_unaligned();
        output = ptr::null_mut();
        assert_eq!(
            pointers::unmarshal(stub as usize, &mut output as *mut _ as usize, fmt as usize),
            Err(BAD_STUB_DATA)
        );
        assert_eq!(stub.add(312).cast::<usize>().read_unaligned(), head);
        assert_eq!(cursor.read_unaligned(), start);
        assert!(output.is_null());
        let cycle = [0x11u8, 0x14, 0xfe, 0xff];
        assert_eq!(
            pointers::buffer_size(stub as usize, cell as usize, cycle.as_ptr() as usize),
            Err(CANNOT_SUPPORT)
        );
    }
}

#[test]
fn ndr_indirect_narrow_scalars_and_records_keep_wire_and_native_sizes_separate() {
    unsafe {
        for (inner, value, native, encoded, borrowed) in [
            (&[0x12u8, 8, 13, 0x5c][..], 0x1234u64, 4, 6, false),
            (&[0x12, 8, 0xb8, 0x5c], 0xffff_ffff_8000_0001, 8, 8, false),
            (&[0x12, 8, 0xb9, 0x5c], 0x8000_0001, 8, 8, false),
            // Object pointers always allocate, even for a flat record.
            (&[0x13, 0, 2, 0, 0x15, 3, 8, 0, 9, 9, 0x5b], 0x1122_3344_5566_7788, 8, 12, false),
            (&[0x12, 0, 2, 0, 0x1d, 3, 8, 0, 9, 0x5b], 0x1122_3344_5566_7788, 8, 12, true),
        ] {
            let mut raw = [0u8; 401];
            let stub = raw.as_mut_ptr().add(1);
            let mut wire = [u64::MAX; 4];
            let base = value_buffer(stub, &mut wire, 0);
            let cursor = stub.add(8).cast::<usize>();
            stub.add(128).cast::<usize>().write_unaligned(NdrOleFree as *const () as usize);
            let mut descriptor = vec![0x11u8, 0x10, 2, 0];
            descriptor.extend_from_slice(inner);
            let fmt = descriptor.as_ptr();
            let mut slot = [0xbbu8; 10];
            let cell = slot.as_mut_ptr().add(1);
            cell.cast::<usize>().write_unaligned(ptr::addr_of!(value) as usize);
            NdrPointerBufferSize(stub, cell, fmt);
            assert_eq!(stub.add(40).cast::<u32>().read_unaligned(), encoded);
            assert!(NdrPointerMarshall(stub, cell, fmt).is_null());
            assert_eq!(cursor.read_unaligned(), base + encoded as usize);
            assert_eq!(wire[0] as u32, 0x20000);
            cursor.write_unaligned(base);
            assert_eq!(NdrPointerMemorySize(stub, fmt), 8 + native as u32);
            cursor.write_unaligned(base);
            let mut outer = ptr::null_mut();
            assert!(NdrPointerUnmarshall(stub, &mut outer, fmt, 0).is_null());
            assert_eq!(crate::heap::size(outer.cast()), Some(32));
            let referent = outer.cast::<*mut u8>().read_unaligned();
            assert_eq!(referent as usize == base + 4, borrowed);
            if !borrowed {
                assert_eq!(crate::heap::size(referent.cast()), Some(32));
            }
            assert_eq!(std::slice::from_raw_parts(referent, native), &value.to_le_bytes()[..native]);
            assert_eq!((slot[0], slot[9]), (0xbb, 0xbb));
            NdrPointerFree(stub, outer, fmt);
            assert_eq!(crate::heap::size(outer.cast()), None);
            if !borrowed {
                assert_eq!(crate::heap::size(referent.cast()), None);
            }
        }
    }
}

#[test]
fn ndr_indirect_rejects_invalid_referents_before_allocating_the_slot() {
    unsafe {
        let mut raw = [0u8; 401];
        let stub = raw.as_mut_ptr().add(1);
        let mut wire = [0u64; 2];
        wire[0] = 1 | (9u64 << 32);
        let base = value_buffer(stub, &mut wire, 0);
        stub.add(24).cast::<usize>().write_unaligned(base + 8);
        let mut output = 0usize;
        for (target, status) in [
            (&[0x15u8, 3, 8, 0, 8, 8, 0x5b][..], BAD_STUB_DATA),
            (&[0xb7, 9, 1, 0, 0, 0, 3, 0, 0, 0], 1734), // wire value outside range
            (&[0x1b, 3, 4, 0, 0x40, 0, 2, 0, 9, 0x5b], 1734), // count mismatch
            (&[0x1a, 3, 8, 0, 0, 0, 0, 0, 8, 8, 0x5b], BAD_STUB_DATA),
            (&[0x2a, 0x48, 4, 0, 0, 0, 0xff, 0xff], 1733), // no matching arm
        ] {
            let mut desc = vec![0x11u8, 0x10, 2, 0, 0x12, 0, 2, 0];
            desc.extend_from_slice(target);
            assert_eq!(
                pointers::unmarshal(stub as usize, ptr::addr_of_mut!(output) as usize, desc.as_ptr() as usize),
                Err(status)
            );
            assert_eq!(output, 0);
            assert_eq!(stub.add(8).cast::<usize>().read_unaligned(), base);
            assert_eq!(stub.add(312).cast::<usize>().read_unaligned(), 0);
        }
    }
}

#[test]
fn stub_buffer_query_interface_increments_only_supported_identities() {
    unsafe {
        let iid = [
            0xfcu8, 0x6a, 0xf5, 0xd5, 0x3b, 0x59, 0x1a, 0x10, 0xb5, 0x69, 8, 0, 0x2b, 0x2d, 0xbf, 0x7a,
        ];
        let unknown = [0u8, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
        let no_interface = [0xffu8; 16];
        let vtable = [0usize, CStdStubBuffer_AddRef as *const () as usize, 0];
        let mut object = [0u64; 7];
        let mut output = [0xa5u8; 10];
        let slot = output.as_mut_ptr().add(1).cast::<*mut u8>();
        for offset in [0, 1] {
            let stub = object.as_mut_ptr().cast::<u8>().add(offset);
            stub.cast::<*const usize>().write_unaligned(vtable.as_ptr());
            stub.add(8).cast::<u32>().write_unaligned(1);
            assert_eq!(CStdStubBuffer_AddRef(stub), 2);
            assert_eq!(CStdStubBuffer_QueryInterface(stub, iid.as_ptr(), slot), 0);
            assert_eq!(slot.read_unaligned(), stub);
            assert_eq!(CStdStubBuffer_QueryInterface(stub, unknown.as_ptr(), slot), 0);
            assert_eq!(CStdStubBuffer_CountRefs(stub), 4);
            assert_eq!(
                CStdStubBuffer_QueryInterface(stub, no_interface.as_ptr(), slot),
                0x8000_4002u32 as i32
            );
            assert!(slot.read_unaligned().is_null());
            assert_eq!(
                CStdStubBuffer_QueryInterface(stub, iid.as_ptr(), ptr::null_mut()),
                0x8000_4003u32 as i32
            );
            assert_eq!(CStdStubBuffer_CountRefs(stub), 4);
            assert_eq!((output[0], output[9]), (0xa5, 0xa5));
        }
        assert_eq!(CStdStubBuffer_AddRef(ptr::null_mut()), 0);
    }
}
