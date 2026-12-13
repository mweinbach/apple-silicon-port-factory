//! OID set lifetime and installed-address cases from Wine 12.0-rc2
//! dlls/crypt32/tests/oid.c, Copyright 2005 Juan Lang and 2018 Dmitry
//! Timoshkov (LGPL-2.1-or-later), with publisher-codec round trips.

use super::*;
use std::ptr::{addr_of_mut, null, null_mut};

#[test]
fn installed_addresses_are_case_insensitive_and_encoding_scoped() {
    unsafe {
        let group = c"Test.Crypt32.Lookup".as_ptr().cast();
        let set = CryptInitOIDFunctionSet(group, 0);
        assert!(!set.is_null());
        assert_eq!(
            CryptInitOIDFunctionSet(c"TEST.CRYPT32.LOOKUP".as_ptr().cast(), 1),
            set
        );
        let mut raw = [0u8; 33];
        let entry = raw.as_mut_ptr().add(1).cast::<usize>();
        let mut key = *b"localKey\0";
        entry.write_unaligned(key.as_ptr() as usize);
        entry.add(1).write_unaligned(0x1_2345_6789);
        entry.add(2).write_unaligned(1001);
        entry.add(3).write_unaligned(0x2_3456_789a);
        assert_eq!(
            CryptInstallOIDFunctionAddress(null_mut(), 1, group, 2, entry.cast(), 1),
            TRUE
        );
        key.fill(0);
        let mut slots = [0u8; 17];
        let function = slots.as_mut_ptr().add(1).cast::<*mut c_void>();
        let reference = function.add(1);
        assert_eq!(
            CryptGetOIDFunctionAddress(set, 0, 1001 as LPCSTR, 0, function, reference),
            FALSE
        );
        assert!(function.read_unaligned().is_null());
        assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        for (key, expected) in [
            (1001 as LPCSTR, 0x2_3456_789ausize),
            (c"LOCALKEY".as_ptr().cast(), 0x1_2345_6789usize),
        ] {
            assert_eq!(
                CryptGetOIDFunctionAddress(set, 0x10001, key, 0, function, reference),
                TRUE
            );
            assert_eq!(function.read_unaligned() as usize, expected);
            assert_eq!(
                CryptGetOIDFunctionAddress(set, 0x10001, key, 1, function, reference),
                TRUE
            );
            assert_eq!(function.read_unaligned() as usize, expected);
            assert!(reference.read_unaligned().is_null());
            assert_eq!(
                CryptFreeOIDFunctionAddress(reference.read_unaligned(), 0),
                TRUE
            );
        }
        assert_eq!(
            CryptGetOIDFunctionAddress(null_mut(), 1, 1001 as LPCSTR, 0, function, reference),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
    }
}

#[test]
fn publisher_oid_registrations_resolve_both_key_forms_and_release_each_reference() {
    unsafe {
        let name = c"CryptDllEncodeObject".as_ptr().cast();
        let set = CryptInitOIDFunctionSet(name, 0);
        let mut address = null_mut();
        let mut handle = null_mut();
        for key in [
            2008 as LPCSTR,
            2009 as LPCSTR,
            c"1.3.6.1.4.1.311.2.1.28".as_ptr().cast(),
        ] {
            assert_eq!(
                CryptGetOIDFunctionAddress(set, 1, key, 1, &mut address, &mut handle),
                FALSE
            );
            assert!(address.is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(
                CryptGetOIDFunctionAddress(set, 1, key, 0, &mut address, &mut handle),
                TRUE
            );
            assert_eq!(
                address,
                wintrust::WVTAsn1SpcLinkEncode as *const () as *mut c_void
            );
            assert!(!handle.is_null());
            assert_eq!(CryptFreeOIDFunctionAddress(handle, 0), TRUE);
            assert_eq!(CryptFreeOIDFunctionAddress(handle, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
        assert_eq!(
            CryptGetOIDFunctionAddress(set, 1, 1 as LPCSTR, 0, &mut address, &mut handle),
            FALSE
        );
        assert!(address.is_null());
        assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        let mut typ = 0;
        let mut len = 0;
        let field = crate::strings::to_wide_z("FuncName");
        assert_eq!(
            CryptGetOIDFunctionValue(
                1,
                name,
                2006 as LPCSTR,
                field.as_ptr(),
                &mut typ,
                null_mut(),
                &mut len
            ),
            TRUE
        );
        let expected = crate::strings::to_wide_z("WVTAsn1SpcStatementTypeEncode");
        assert_eq!((typ, len), (1, expected.len() as u32 * 2));
        let mut raw = vec![0xcc; len as usize + 2];
        let bytes = raw.as_mut_ptr().add(1);
        len -= 1;
        assert_eq!(
            CryptGetOIDFunctionValue(
                1,
                name,
                2006 as LPCSTR,
                field.as_ptr(),
                null_mut(),
                bytes,
                &mut len
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
        assert!(raw.iter().all(|b| *b == 0xcc));
        assert_eq!(
            CryptGetOIDFunctionValue(
                1,
                name,
                2006 as LPCSTR,
                field.as_ptr(),
                null_mut(),
                bytes,
                &mut len
            ),
            TRUE
        );
        assert_eq!(
            &raw[1..raw.len() - 1],
            expected
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn publisher_codec_dispatch_supports_alloc_and_malformed_input() {
    unsafe {
        let expected = [0x30u8, 6, 1, 1, 0xff, 1, 1, 0];
        let input = [1u32, 0];
        let key = c"1.3.6.1.4.1.311.2.1.27".as_ptr().cast();
        let mut encoded = null_mut::<u8>();
        let mut size = 0u32;
        assert_eq!(
            CryptEncodeObject(1, key, input.as_ptr().cast(), null_mut(), &mut size),
            TRUE
        );
        assert_eq!(size, 8);
        assert_eq!(
            CryptEncodeObjectEx(
                1,
                2002 as LPCSTR,
                input.as_ptr().cast(),
                0x8000,
                null(),
                addr_of_mut!(encoded).cast(),
                &mut size
            ),
            TRUE
        );
        assert!(!encoded.is_null());
        assert_eq!(std::slice::from_raw_parts(encoded, size as usize), expected);
        let mut raw = [0xccu8; 10];
        let decoded = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
        let mut output_size = 0;
        assert_eq!(
            CryptDecodeObjectEx(
                1,
                key,
                encoded,
                size,
                0x8000,
                null(),
                decoded.cast(),
                &mut output_size
            ),
            TRUE
        );
        let info = decoded.read_unaligned();
        assert_eq!(output_size, 8);
        assert_eq!(info.cast::<[u32; 2]>().read_unaligned(), input);
        assert_eq!((raw[0], raw[9]), (0xcc, 0xcc));
        assert!(crate::kernel32::memory::LocalFree(info).is_null());
        assert_eq!(
            CryptDecodeObjectEx(
                1,
                key,
                encoded,
                size - 1,
                0x8000,
                null(),
                decoded.cast(),
                &mut output_size
            ),
            FALSE
        );
        assert!(decoded.read_unaligned().is_null());
        assert!(crate::kernel32::memory::LocalFree(encoded.cast()).is_null());
    }
}

// Wine 12.0-rc2 dlls/wintrust/tests/asn.c (Copyright 2007 Juan Lang,
// LGPL-2.1-or-later) checks the failed sizing pass for a non-IA5 SPC URL.
#[test]
fn publisher_invalid_url_writes_zero_on_failed_sizing_pass() {
    unsafe {
        let wide = crate::strings::to_wide_z("雪");
        let link = [1usize, wide.as_ptr() as usize, 0, 0, 0];
        let mut encoded = 7usize as *mut u8;
        let mut size = 1;
        assert_eq!(
            CryptEncodeObjectEx(
                1,
                2005 as LPCSTR,
                link.as_ptr().cast(),
                0x8000,
                null(),
                addr_of_mut!(encoded).cast(),
                &mut size,
            ),
            FALSE
        );
        assert!(encoded.is_null());
        assert_eq!(size, 0);
        assert_eq!(crate::teb::last_error(), 0x8009_2022);
    }
}

#[test]
fn registered_callback_reports_values_and_propagates_stop() {
    // Use the exact nine integer slots accepted by the native fallback
    // of the guest bridge, including pvArg in the final stack slot.
    unsafe extern "win64" fn visit(
        encoding: u64,
        group: u64,
        key: u64,
        count: u64,
        types: u64,
        names: u64,
        values: u64,
        lengths: u64,
        arg: u64,
    ) -> u64 {
        let seen = arg as *mut u32;
        let mut valid = encoding == 1 && count == 2;
        for i in 0..2 {
            let name = (names as *const LPCWSTR).add(i).read_unaligned();
            let value = (values as *const LPCWSTR).add(i).read_unaligned();
            let n = (lengths as *const u32).add(i).read_unaligned();
            let mut actual = 0;
            valid &= CryptGetOIDFunctionValue(
                1,
                group as LPCSTR,
                key as LPCSTR,
                name,
                null_mut(),
                null_mut(),
                &mut actual,
            ) == TRUE;
            valid &= n == actual && (types as *const u32).add(i).read_unaligned() == 1;
            valid &= if i == 0 {
                oid::wide_matches(value, b"WVTAsn1SpcSigInfoEncode")
            } else {
                oid::wide_matches(value, b"WINTRUST.DLL")
            };
        }
        if !valid {
            seen.write_unaligned(u32::MAX);
            return 0;
        }
        let n = seen.read_unaligned();
        seen.write_unaligned(n + 1);
        u64::from(n == 0)
    }
    unsafe {
        let callback = visit as *const () as usize;
        crate::register_native_va(callback as u64, callback);
        let mut counter = [0u8; 5];
        let seen = counter.as_mut_ptr().add(1).cast::<u32>();
        let name = c"CRYPTDLLencodeOBJECT".as_ptr().cast();
        assert_eq!(
            CryptEnumOIDFunction(u32::MAX, name, 2130 as LPCSTR, 0, seen.cast(), callback,),
            TRUE
        );
        assert_eq!(seen.read_unaligned(), 1);
        assert_eq!(
            CryptEnumOIDFunction(
                0x1_0001,
                name,
                c"1.3.6.1.4.1.311.2.1.30".as_ptr().cast(),
                0,
                seen.cast(),
                callback,
            ),
            FALSE
        );
        assert_eq!(seen.read_unaligned(), 2);
        assert_eq!(
            CryptEnumOIDFunction(0x1_0000, null(), null(), 0, seen.cast(), callback),
            TRUE
        );
        assert_eq!(seen.read_unaligned(), 2);
        assert_eq!(
            CryptEnumOIDFunction(1, null(), null(), 0, seen.cast(), 0),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        let mut bytes = [0u8; 38];
        let mut n = 38;
        let info = [0u8; 40];
        assert_eq!(
            CryptEncodeObject(
                1,
                2130 as LPCSTR,
                info.as_ptr().cast(),
                bytes.as_mut_ptr(),
                &mut n
            ),
            TRUE
        );
        assert_eq!(n, 38);
        assert_eq!(&bytes[..7], &[0x30, 36, 2, 1, 0, 4, 16]);
        assert_eq!(&bytes[23..], &[2, 1, 0].repeat(5));
        let mut decoded = [0xcc; 40];
        n = 40;
        assert_eq!(
            CryptDecodeObjectEx(
                1,
                c"1.3.6.1.4.1.311.2.1.30".as_ptr().cast(),
                bytes.as_ptr(),
                38,
                0,
                null(),
                decoded.as_mut_ptr().cast(),
                &mut n
            ),
            TRUE
        );
        assert_eq!(decoded, info);
    }
}

#[test]
fn publisher_agency_accepts_omitted_optional_fields() {
    unsafe {
        let input = [0u64; 4];
        let mut encoded = [0xeeu8; 4];
        let mut size = 2;
        assert_eq!(
            CryptEncodeObject(
                1,
                2000 as LPCSTR,
                input.as_ptr().cast(),
                encoded.as_mut_ptr().add(1),
                &mut size
            ),
            TRUE
        );
        assert_eq!(encoded, [0xee, 0x30, 0, 0xee]);
        let key = c"1.3.6.1.4.1.311.2.1.10".as_ptr().cast();
        let mut decoded = [0xffu8; 34];
        let mut length = 32;
        assert_eq!(
            CryptDecodeObjectEx(
                1,
                key,
                encoded.as_ptr().add(1),
                size,
                0,
                null(),
                decoded.as_mut_ptr().add(1).cast(),
                &mut length
            ),
            TRUE
        );
        assert_eq!(length, 32);
        assert_eq!(&decoded[1..33], &[0; 32]);
        assert_eq!((decoded[0], decoded[33]), (0xff, 0xff));
    }
}

unsafe fn install_codec(group: &std::ffi::CStr, key: LPCSTR, callback: *const ()) {
    let address = callback as usize;
    crate::register_native_va(address as u64, address);
    let entry = [key as usize, address];
    assert_eq!(
        CryptInstallOIDFunctionAddress(
            null_mut(),
            1,
            group.as_ptr().cast(),
            1,
            entry.as_ptr().cast(),
            1
        ),
        TRUE
    );
}

#[test]
fn installed_encoders_prefer_the_requested_abi_and_allow_reentry() {
    unsafe extern "win64" fn legacy(
        encoding: u64,
        key: u64,
        input: u64,
        output: u64,
        size: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        // Re-enter both tables from the callback. The dispatcher must
        // release each lock before the guest can run.
        let name = c"CryptDllEncodeObject".as_ptr().cast();
        let set = CryptInitOIDFunctionSet(name, 0);
        let mut function = null_mut();
        let mut token = null_mut();
        if encoding != 0x1_0001
            || input == 0
            || CryptGetOIDFunctionAddress(set, 1, key as LPCSTR, 1, &mut function, &mut token)
                != TRUE
            || function != legacy as *const () as *mut c_void
        {
            return 0;
        }
        store::write_bytes(
            &[0xa1, (input as *const u8).read()],
            output as *mut u8,
            size as *mut u32,
        ) as u64
    }
    unsafe extern "win64" fn extended(
        encoding: u64,
        _: u64,
        input: u64,
        flags: u64,
        parameters: u64,
        output: u64,
        size: u64,
        _: u64,
    ) -> u64 {
        if encoding != 0x1_0001 || input == 0 || flags != 0x20 || parameters != 0 {
            return 0;
        }
        store::write_bytes(
            &[0xb2, (input as *const u8).read()],
            output as *mut u8,
            size as *mut u32,
        ) as u64
    }
    unsafe {
        let key = c"1.3.6.1.4.1.55555.31".as_ptr().cast();
        let legacy_only = 60001 as LPCSTR;
        install_codec(c"CryptDllEncodeObject", key, legacy as *const ());
        install_codec(c"CryptDllEncodeObject", legacy_only, legacy as *const ());
        install_codec(c"CryptDllEncodeObjectEx", key, extended as *const ());
        let input = [0x47u8];
        let mut raw = [0xeeu8; 4];
        let out = raw.as_mut_ptr().add(1);
        let mut bytes = [0x22u8; 6];
        let size = bytes.as_mut_ptr().add(1).cast::<u32>();
        size.write_unaligned(1);
        assert_eq!(
            CryptEncodeObject(0x1_0001, key, input.as_ptr().cast(), out, size),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
        assert_eq!(size.read_unaligned(), 2);
        assert_eq!(raw, [0xee; 4]);
        assert_eq!(
            CryptEncodeObject(0x1_0001, key, input.as_ptr().cast(), out, size),
            TRUE
        );
        assert_eq!(raw, [0xee, 0xa1, 0x47, 0xee]);
        assert_eq!(
            CryptEncodeObjectEx(
                0x1_0001,
                key,
                input.as_ptr().cast(),
                0x20,
                null(),
                out.cast(),
                size
            ),
            TRUE
        );
        assert_eq!(raw, [0xee, 0xb2, 0x47, 0xee]);
        let mut allocated = null_mut::<u8>();
        assert_eq!(
            CryptEncodeObjectEx(
                0x1_0001,
                legacy_only,
                input.as_ptr().cast(),
                0x8000,
                null(),
                addr_of_mut!(allocated).cast(),
                size
            ),
            TRUE
        );
        assert_eq!(size.read_unaligned(), 2);
        assert_eq!(allocated.cast::<[u8; 2]>().read_unaligned(), [0xa1, 0x47]);
        assert!(crate::kernel32::memory::LocalFree(allocated.cast()).is_null());
        assert_eq!((bytes[0], bytes[5]), (0x22, 0x22));
    }
}

#[test]
fn installed_custom_decoders_accept_non_der_and_format_uses_nine_slots() {
    unsafe extern "win64" fn legacy(
        encoding: u64,
        key: u64,
        input: u64,
        len: u64,
        flags: u64,
        output: u64,
        size: u64,
        _: u64,
    ) -> u64 {
        if (encoding, key, len, flags) != (1, 60002, 1, 0x8001) {
            return 0;
        }
        store::write_bytes(
            &[(input as *const u8).read() ^ 0xff],
            output as *mut u8,
            size as *mut u32,
        ) as u64
    }
    unsafe extern "win64" fn extended(
        encoding: u64,
        key: u64,
        input: u64,
        len: u64,
        flags: u64,
        parameters: u64,
        output: u64,
        size: u64,
    ) -> u64 {
        if (encoding, key, len, flags, parameters) != (1, 60003, 1, 2, 0) {
            return 0;
        }
        store::write_bytes(
            &[(input as *const u8).read() ^ 0x0f],
            output as *mut u8,
            size as *mut u32,
        ) as u64
    }
    unsafe extern "win64" fn format(
        encoding: u64,
        kind: u64,
        flags: u64,
        parameters: u64,
        key: u64,
        input: u64,
        len: u64,
        output: u64,
        size: u64,
    ) -> u64 {
        if (encoding, kind, flags, key, len) != (1, 42, 0x10, 60003, 1) || input != parameters {
            return 0;
        }
        store::write_bytes(&[b'Z', 0, 0, 0], output as *mut u8, size as *mut u32) as u64
    }
    unsafe {
        let key = 60002 as LPCSTR;
        let other = 60003 as LPCSTR;
        install_codec(c"CryptDllDecodeObject", key, legacy as *const ());
        install_codec(c"CryptDllDecodeObject", other, legacy as *const ());
        install_codec(c"CryptDllDecodeObjectEx", other, extended as *const ());
        install_codec(c"CryptDllFormatObject", other, format as *const ());
        let mut value = 0x81u8;
        let input = addr_of_mut!(value);
        let mut allocated = null_mut::<u8>();
        let mut size = 0;
        assert_eq!(
            CryptDecodeObjectEx(
                1,
                key,
                input,
                1,
                0x8001,
                null(),
                addr_of_mut!(allocated).cast(),
                &mut size
            ),
            TRUE
        );
        assert_eq!(size, 1);
        assert_eq!(allocated.read(), 0x7e);
        assert!(crate::kernel32::memory::LocalFree(allocated.cast()).is_null());
        let mut raw = [0xccu8; 6];
        let out = raw.as_mut_ptr().add(1).cast();
        assert_eq!(
            CryptDecodeObjectEx(1, other, input, 1, 2, null(), out, &mut size),
            TRUE
        );
        assert_eq!(raw, [0xcc, 0x8e, 0xcc, 0xcc, 0xcc, 0xcc]);
        assert_eq!(
            CryptFormatObject(1, 42, 0x10, input.cast(), other, input, 1, out, &mut size),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
        assert_eq!(size, 4);
        assert_eq!(
            CryptFormatObject(1, 42, 0x10, input.cast(), other, input, 1, out, &mut size),
            TRUE
        );
        assert_eq!(raw, [0xcc, b'Z', 0, 0, 0, 0xcc]);
    }
}

#[test]
fn invalid_installed_address_is_never_called() {
    unsafe {
        let name = c"CryptDllEncodeObject".as_ptr().cast();
        let key = 60004usize;
        let entry = [key, 1];
        assert_eq!(
            CryptInstallOIDFunctionAddress(null_mut(), 1, name, 1, entry.as_ptr().cast(), 1),
            TRUE
        );
        let data = 0x7bu8;
        let mut size = 0;
        assert_eq!(
            CryptEncodeObject(
                1,
                key as LPCSTR,
                std::ptr::addr_of!(data).cast(),
                null_mut(),
                &mut size
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(size, 0);
    }
}

// Win64 layout and allocation cases based on Wine 12.0-rc2
// dlls/crypt32/tests/encode.c, Copyright 2005 Juan Lang, LGPL-2.1-or-later.
#[test]
fn distribution_point_codecs_round_trip_odd_caller_buffers_and_ia5_locations() {
    unsafe {
        let issued: &[u8] = b"\x30\x14\xa0\x05\xa0\x03\x86\x01x\x81\x01\xff\x82\x01\xff\x83\x02\x03\x58\x84\x01\xff";
        let points: &[u8] = b"\x30\x09\x30\x07\xa0\x05\xa0\x03\x86\x01x";
        let names: &[u8] = b"\x30\x06\x86\x01x\x82\x01y";
        for (id, key, input) in [
            (54, c"2.5.29.28", issued),
            (35, c"2.5.29.31", points),
            (12, c"2.5.29.17", names),
        ] {
            let mut raw = [0xccu8; 160];
            let dst = raw.as_mut_ptr().add(1);
            let mut len = 0u32;
            assert_eq!(
                CryptDecodeObjectEx(
                    1,
                    id as LPCSTR,
                    input.as_ptr(),
                    input.len() as u32,
                    0,
                    null(),
                    null_mut(),
                    &mut len
                ),
                TRUE
            );
            let expected = len;
            assert!((64..158).contains(&len));
            len -= 1;
            assert_eq!(
                CryptDecodeObjectEx(
                    1,
                    id as LPCSTR,
                    input.as_ptr(),
                    input.len() as u32,
                    0,
                    null(),
                    dst.cast(),
                    &mut len
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
            assert_eq!(len, expected);
            assert_eq!(raw, [0xcc; 160]);
            assert_eq!(
                CryptDecodeObjectEx(
                    1,
                    id as LPCSTR,
                    input.as_ptr(),
                    input.len() as u32,
                    0,
                    null(),
                    dst.cast(),
                    &mut len
                ),
                TRUE
            );
            assert_eq!((raw[0], raw[1 + len as usize]), (0xcc, 0xcc));
            if id == 54 {
                for at in [0, 8, 24, 28, 32, 56] {
                    assert_eq!(dst.add(at).cast::<u32>().read_unaligned(), 1);
                }
                assert_eq!(dst.add(48).cast::<u32>().read_unaligned(), 3);
                let mask = dst.add(40).cast::<*const u8>().read_unaligned();
                assert_eq!(mask.read(), 0x58);
                let entry = dst.add(16).cast::<*const u8>().read_unaligned();
                assert_eq!(entry.cast::<u32>().read_unaligned(), 7);
                let url = entry.add(8).cast::<LPCWSTR>().read_unaligned();
                assert_eq!(url.read_unaligned(), u16::from(b'x'));
                assert_eq!(url.add(1).read_unaligned(), 0);
            }
            let mut encoded: *mut c_void = null_mut();
            assert_eq!(
                CryptEncodeObjectEx(
                    1,
                    key.as_ptr().cast(),
                    dst.cast(),
                    0x8000,
                    null(),
                    addr_of_mut!(encoded).cast(),
                    &mut len
                ),
                TRUE
            );
            assert_eq!(len as usize, input.len());
            assert_eq!(
                std::slice::from_raw_parts(encoded.cast::<u8>(), len as usize),
                input
            );
            crate::kernel32::memory::LocalFree(encoded);
        }
    }
}

#[test]
fn distribution_encode_errors_return_win64_character_and_entry_indices() {
    unsafe {
        let good = crate::strings::to_wide_z("local");
        let bad = crate::strings::to_wide_z("example\u{226f}");
        let mut entries = [0u8; 49];
        let entry = entries.as_mut_ptr().add(1);
        for (at, value) in [(0, &good), (24, &bad)] {
            entry.add(at).cast::<u32>().write_unaligned(7);
            entry
                .add(at + 8)
                .cast::<LPCWSTR>()
                .write_unaligned(value.as_ptr());
        }
        let mut point = [0u8; 65];
        let data = point.as_mut_ptr().add(1);
        data.cast::<u32>().write_unaligned(1);
        data.add(8).cast::<u32>().write_unaligned(2);
        data.add(16).cast::<*mut u8>().write_unaligned(entry);
        let mut output = 1usize as *mut c_void;
        let mut len = 99;
        assert_eq!(
            CryptEncodeObjectEx(
                1,
                54 as LPCSTR,
                data.cast(),
                0x8000,
                null(),
                addr_of_mut!(output).cast(),
                &mut len
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0x8009_2022);
        assert_eq!(len, (1 << 16) | 7);
        assert!(output.is_null());
        data.cast::<u32>().write_unaligned(2);
        assert_eq!(
            CryptEncodeObject(1, 54 as LPCSTR, data.cast(), null_mut(), &mut len),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);
        assert_eq!(
            CryptEncodeObject(1, 54 as LPCSTR, null(), null_mut(), &mut len),
            FALSE
        );
        assert_eq!(crate::teb::last_error() as u32, 0xc000_0005);
        data.cast::<u32>().write_unaligned(u32::MAX);
        assert_eq!(
            CryptEncodeObject(1, 35 as LPCSTR, data.cast(), null_mut(), &mut len),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0x8009_3104);
    }
}

#[test]
fn public_extension_fields_reject_nonminimal_lengths_and_incomplete_oid_arcs() {
    use super::asn1::{
        encode_der_tlv, parse_der_item, strict_der_children, valid_der_oid, validate_der_name,
    };

    for length in [0, 1, 127, 128, 255, 256, 65535, 65536] {
        let bytes = encode_der_tlv(4, &vec![0u8; length]);
        assert_eq!(strict_der_children(&bytes, 1).unwrap()[0].val.len(), length);
        assert!(strict_der_children(&bytes, 0).is_none());
    }
    for (data, expected) in [
        (&b"\x06\x01\x2a"[..], true),
        (b"\x06\x03\x2a\x81\x00", true),
        (b"\x06\x00", false),
        (b"\x06\x02\x2a\x81", false),
        (b"\x06\x03\x2a\x80\x01", false),
        (b"\x06\x81\x01\x2a", false),
        (b"\x06\x82\x00\x01\x2a", false),
    ] {
        let (oid, _) = parse_der_item(data).unwrap();
        assert_eq!(valid_der_oid(&oid), expected);
    }

    let name = b"\x31\x08\x30\x06\x06\x01\x2a\x13\x01x";
    assert_eq!(validate_der_name(name), Some(()));
    assert_eq!(validate_der_name(b"\x31\x00"), None);
    assert_eq!(
        validate_der_name(b"\x31\x08\x30\x06\x06\x01\x80\x13\x01x"),
        None
    );
    assert_eq!(
        validate_der_name(b"\x31\x81\x08\x30\x06\x06\x01\x2a\x13\x01x"),
        None
    );

    let location = b"\x30\x09\xa0\x07\xa0\x05\x86\x81\x02xy";
    assert!(super::distribution::issuing(location).is_err());
}

#[test]
fn codec_allocation_and_release_callbacks_are_individually_optional() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    static ALLOCATED: AtomicUsize = AtomicUsize::new(0);
    static FREED: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn allocate(
        len: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        ALLOCATED.store(len as usize, SeqCst);
        crate::kernel32::memory::LocalAlloc(0, len as usize) as u64
    }
    unsafe extern "win64" fn release(
        ptr: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        if crate::kernel32::memory::LocalFree(ptr as *mut c_void).is_null() {
            FREED.fetch_add(1, SeqCst);
        }
        // Cleanup must not mask the error returned by the provider.
        crate::teb::set_last_error(err::ERROR_ACCESS_DENIED);
        0
    }
    unsafe extern "win64" fn reject_second_pass(
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        dst: u64,
        size: u64,
        _: u64,
    ) -> u64 {
        (size as *mut u32).write_unaligned(7);
        if dst == 0 {
            return 1;
        }
        let zeroed = std::slice::from_raw_parts(dst as *const u8, 7) == [0; 7];
        crate::teb::set_last_error(if zeroed {
            err::ERROR_INVALID_DATA
        } else {
            err::ERROR_INVALID_PARAMETER
        });
        0
    }
    unsafe {
        ALLOCATED.store(0, SeqCst);
        FREED.store(0, SeqCst);
        let allocate = allocate as *const () as usize;
        let release = release as *const () as usize;
        crate::register_native_va(allocate as u64, allocate);
        crate::register_native_va(release as u64, release);
        let alloc_only = [24, allocate, 0];
        let free_only = [24, 0, release];
        let mut dst: *mut c_void = null_mut();
        let mut size = 0;
        assert_eq!(
            CryptDecodeObjectEx(
                1,
                54 as LPCSTR,
                b"\x30\x00".as_ptr(),
                2,
                0x8000,
                alloc_only.as_ptr().cast(),
                addr_of_mut!(dst).cast(),
                &mut size
            ),
            TRUE
        );
        assert!(!dst.is_null());
        assert_eq!((size, ALLOCATED.load(SeqCst)), (64, 64));
        assert!(crate::kernel32::memory::LocalFree(dst).is_null());
        let key = c"1.3.6.1.4.1.55555.417".as_ptr().cast();
        install_codec(
            c"CryptDllDecodeObject",
            key,
            reject_second_pass as *const (),
        );
        assert_eq!(
            CryptDecodeObjectEx(
                1,
                key,
                b"x".as_ptr(),
                1,
                0x8000,
                free_only.as_ptr().cast(),
                addr_of_mut!(dst).cast(),
                &mut size
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);
        assert_eq!((size, FREED.load(SeqCst)), (7, 1));
        assert!(dst.is_null());
    }
}
