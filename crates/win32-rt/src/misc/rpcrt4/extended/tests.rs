use super::super::*;
use super::*;
use std::ptr;

const INFO_SIZE: usize = PARAMS + MAX_PARAMS * PARAM_SIZE;

fn info(count: i32, status: u32) -> [u8; INFO_SIZE] {
    let mut data = [0u8; INFO_SIZE];
    data[..4].copy_from_slice(&VERSION.to_le_bytes());
    data[COUNT..COUNT + 4].copy_from_slice(&count.to_le_bytes());
    data[STATUS..STATUS + 4].copy_from_slice(&status.to_le_bytes());
    data
}

unsafe fn parameter<T: Copy>(base: usize, i: usize, kind: u32, value: T) {
    let pos = PARAMS + i * PARAM_SIZE;
    set(base, pos, kind);
    set(base, pos + VALUE, value);
}

#[test]
fn extended_error_exports_match_the_win64_header() {
    macro_rules! check {
        ($name:ident($($ty:ty),*) -> $ret:ty) => {{
            let entry: unsafe extern "win64" fn($($ty),*) -> $ret = $name;
            assert_eq!(crate::lookup("rpcrt4.dll", stringify!($name)), Some(entry as *const ()));
        }};
    }
    check!(RpcErrorAddRecord(*const u8) -> i32);
    check!(RpcErrorClearInformation() -> ());
    check!(RpcErrorStartEnumeration(*mut u8) -> i32);
    check!(RpcErrorResetEnumeration(*mut u8) -> i32);
    check!(RpcErrorGetNumberOfRecords(*mut u8, *mut i32) -> i32);
    check!(RpcErrorGetNextRecord(*mut u8, i32, *mut u8) -> i32);
    check!(RpcErrorEndEnumeration(*mut u8) -> i32);
}

#[test]
fn empty_chain_and_invalid_parameters_never_create_a_snapshot() {
    unsafe {
        RpcErrorClearInformation();
        let mut handle = [0x55; 24];
        let slot = handle.as_mut_ptr();
        assert_eq!(RpcErrorStartEnumeration(slot), ENTRY_NOT_FOUND);
        assert_eq!(RpcErrorStartEnumeration(ptr::null_mut()), INVALID_ARG);
        assert_eq!(RpcErrorStartEnumeration(usize::MAX as *mut u8), INVALID_ARG);
        assert_eq!(RpcErrorResetEnumeration(slot), INVALID_ARG);
        assert_eq!(RpcErrorEndEnumeration(slot), INVALID_ARG);
        assert_eq!(RpcErrorAddRecord(ptr::null()), INVALID_ARG);
        assert_eq!(RpcErrorAddRecord(usize::MAX as *const u8), INVALID_ARG);
        for offset in [0, COMPUTER_NAME, PROCESS_ID, COMPONENT, LOCATION, FLAGS] {
            let mut record = info(0, 7);
            record[offset] = 2;
            assert_eq!(RpcErrorAddRecord(record.as_ptr()), INVALID_ARG);
        }
        for count in [-1, 5] {
            assert_eq!(RpcErrorAddRecord(info(count, 7).as_ptr()), INVALID_ARG);
        }
        for (kind, value) in [(0, 0), (1, 0), (2, usize::MAX), (7, usize::MAX), (8, 0)] {
            let mut record = info(1, 7);
            parameter(record.as_mut_ptr() as usize, 0, kind, value);
            assert_eq!(RpcErrorAddRecord(record.as_ptr()), INVALID_ARG);
        }
        assert_eq!(RpcErrorStartEnumeration(slot), ENTRY_NOT_FOUND);
        assert_eq!(handle, [0x55; 24]);
    }
}

#[test]
fn numeric_parameters_and_utc_time_survive_short_buffers_and_reset() {
    unsafe {
        RpcErrorClearInformation();
        let mut raw = [0xa5u8; INFO_SIZE + 2];
        let p = raw.as_mut_ptr().add(1);
        let base = p as usize;
        p.cast::<[u8; INFO_SIZE]>()
            .write_unaligned(info(4, 0x87654321));
        set(base, TIME, u64::MAX);
        parameter(base, 0, 3, -7i32);
        parameter(base, 1, 4, -2i16);
        parameter(base, 2, 5, 0xaabb_ccdd_1122_3344u64);
        parameter(base, 3, 6, 0u64);
        assert_eq!(RpcErrorAddRecord(p), OK);
        let mut h = [0x5a; 26];
        let slot = h.as_mut_ptr().add(1);
        assert_eq!(RpcErrorStartEnumeration(slot), OK);
        RpcErrorClearInformation();

        for (count, flags, expected) in [
            (3, 0, BUFFER_TOO_SMALL),
            (-1, 0, INVALID_ARG),
            (4, 1, INVALID_ARG),
        ] {
            let mut before = info(count, 0);
            before[FLAGS] = flags;
            p.cast::<[u8; INFO_SIZE]>().write_unaligned(before);
            assert_eq!(RpcErrorGetNextRecord(slot, 1, p), expected);
            assert_eq!(p.cast::<[u8; INFO_SIZE]>().read_unaligned(), before);
        }
        assert_eq!(RpcErrorGetNextRecord(slot, 1, ptr::null_mut()), INVALID_ARG);
        p.cast::<[u8; INFO_SIZE]>().write_unaligned(info(4, 0));
        set(base, FLAGS, USE_FILE_TIME);
        assert_eq!(RpcErrorGetNextRecord(slot, 0, p), OK);
        assert_eq!(field::<usize>(base, COMPUTER_NAME), Ok(0));
        assert_eq!(field::<u32>(base, PROCESS_ID), Ok(std::process::id()));
        assert_eq!(field::<u32>(base, COMPONENT), Ok(1));
        assert_eq!(field::<u32>(base, STATUS), Ok(0x87654321));
        assert_eq!(field::<u16>(base, LOCATION), Ok(0));
        assert_eq!(field::<u16>(base, FLAGS), Ok(0));
        assert_eq!(field::<i32>(base, COUNT), Ok(4));
        for (i, kind) in [3, 4, 5, 6].into_iter().enumerate() {
            assert_eq!(field::<u32>(base, PARAMS + i * PARAM_SIZE), Ok(kind));
        }
        assert_eq!(field::<i32>(base, PARAMS + VALUE), Ok(-7));
        assert_eq!(field::<i16>(base, PARAMS + PARAM_SIZE + VALUE), Ok(-2));
        assert_eq!(
            field::<u64>(base, PARAMS + 2 * PARAM_SIZE + VALUE),
            Ok(0xaabb_ccdd_1122_3344)
        );
        let ticks = field::<u64>(base, TIME).unwrap();
        assert_ne!(ticks, u64::MAX);
        assert_eq!(RpcErrorGetNextRecord(slot, 0, p), ENTRY_NOT_FOUND);
        assert_eq!(RpcErrorResetEnumeration(slot), OK);
        assert_eq!(RpcErrorGetNextRecord(slot, 0, p), OK);
        let utc = crate::kernel32::time::filetime_to_systemtime(ticks);
        assert_eq!(field::<u16>(base, TIME), Ok(utc.wYear));
        assert_eq!(field::<u16>(base, TIME + 14), Ok(utc.wMilliseconds));
        assert_eq!(RpcErrorEndEnumeration(slot), OK);
        assert_eq!(h[1..25], [0; 24]);
        assert_eq!(
            (h[0], h[25], raw[0], raw[INFO_SIZE + 1]),
            (0x5a, 0x5a, 0xa5, 0xa5)
        );
        assert_eq!(RpcErrorResetEnumeration(slot), INVALID_ARG);
    }
}

#[test]
fn number_of_records_counts_the_snapshot_independently_of_the_cursor() {
    unsafe {
        RpcErrorClearInformation();
        // Zero-parameter records need only the fields through Count.
        let mut short = [0x55; COUNT + 6];
        let p = short.as_mut_ptr().add(1);
        for status in [111, 222] {
            ptr::copy_nonoverlapping(info(0, status).as_ptr(), p, COUNT + 4);
            assert_eq!(RpcErrorAddRecord(p), OK);
        }
        let mut handle = [0u8; 24];
        let slot = handle.as_mut_ptr();
        assert_eq!(RpcErrorStartEnumeration(slot), OK);
        let mut storage = [0x5au8; 6];
        let count = storage.as_mut_ptr().add(1).cast::<i32>();
        assert_eq!(
            RpcErrorGetNumberOfRecords(slot, ptr::null_mut()),
            INVALID_ARG
        );
        assert_eq!(
            RpcErrorGetNumberOfRecords(slot, slot.add(1).cast()),
            INVALID_ARG
        );
        assert_eq!(RpcErrorAddRecord(info(0, 333).as_ptr()), OK);
        for status in [222, 111] {
            assert_eq!(RpcErrorGetNumberOfRecords(slot, count), OK);
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!(RpcErrorGetNextRecord(slot, 0, p), OK);
            assert_eq!(field::<u32>(p as usize, STATUS), Ok(status));
        }
        assert_eq!(RpcErrorGetNextRecord(slot, 0, p), ENTRY_NOT_FOUND);
        assert_eq!(RpcErrorGetNumberOfRecords(slot, count), OK);
        assert_eq!(count.read_unaligned(), 2);
        let stale = handle;
        assert_eq!(RpcErrorStartEnumeration(slot), OK);
        let current = handle;
        slot.cast::<[u8; 24]>().write_unaligned(stale);
        assert_eq!(RpcErrorGetNumberOfRecords(slot, count), INVALID_ARG);
        slot.cast::<[u8; 24]>().write_unaligned(current);
        assert_eq!(RpcErrorGetNumberOfRecords(slot, count), OK);
        assert_eq!(count.read_unaligned(), 3);
        assert_eq!(RpcErrorEndEnumeration(slot), OK);
        assert_eq!(RpcErrorGetNumberOfRecords(slot, count), INVALID_ARG);
        assert_eq!((storage[0], storage[5]), (0x5a, 0x5a));
        assert_eq!((short[0], short[COUNT + 5]), (0x55, 0x55));
        RpcErrorClearInformation();
    }
}

#[test]
fn string_fields_are_snapshotted_or_copied_to_the_process_heap() {
    unsafe {
        RpcErrorClearInformation();
        let mut ansi = [b'A', 0xff, 0];
        let mut wide_bytes = [0x5au8; 7];
        let wide = wide_bytes.as_mut_ptr().add(1).cast::<u16>();
        wide.cast::<[u16; 3]>().write_unaligned([0xd800, 0x0062, 0]);
        let mut input = info(2, 77);
        let base = input.as_mut_ptr() as usize;
        parameter(base, 0, 1, ansi.as_ptr());
        parameter(base, 1, 2, wide);
        assert_eq!(RpcErrorAddRecord(input.as_ptr()), OK);
        ansi.fill(0);
        wide_bytes.fill(0);
        let mut handle = [0; 24];
        let slot = handle.as_mut_ptr();
        assert_eq!(RpcErrorStartEnumeration(slot), OK);
        RpcErrorClearInformation();
        let mut out = info(4, 0);
        let p = out.as_mut_ptr();
        let base = p as usize;
        assert_eq!(RpcErrorGetNextRecord(slot, 0, p), OK);
        let borrowed_a = field::<*mut u8>(base, PARAMS + VALUE).unwrap();
        let borrowed_w = field::<*mut u16>(base, PARAMS + PARAM_SIZE + VALUE).unwrap();
        assert_eq!(field::<u32>(base, COUNT), Ok(2));
        assert_eq!(RpcErrorResetEnumeration(slot), OK);
        assert_eq!(RpcErrorGetNextRecord(slot, -1, p), OK);
        let copied_a = field::<*mut u8>(base, PARAMS + VALUE).unwrap();
        let copied_w = field::<*mut u16>(base, PARAMS + PARAM_SIZE + VALUE).unwrap();
        assert_ne!(copied_a, borrowed_a);
        assert_ne!(copied_w, borrowed_w);
        assert_eq!(binding::component(borrowed_a).unwrap(), [b'A', 0xff]);
        assert_eq!(binding::component(borrowed_w).unwrap(), [0xd800, 0x0062]);
        assert_eq!(RpcErrorEndEnumeration(slot), OK);
        assert_eq!(crate::heap::size(copied_a.cast()), Some(3));
        assert_eq!(crate::heap::size(copied_w.cast()), Some(6));
        assert_eq!(binding::component(copied_a).unwrap(), [b'A', 0xff]);
        assert_eq!(binding::component(copied_w).unwrap(), [0xd800, 0x0062]);
        assert!(crate::heap::free(copied_a.cast()));
        assert!(crate::heap::free(copied_w.cast()));
    }
}

#[test]
fn enumeration_can_move_threads_without_sharing_thread_local_errors() {
    unsafe {
        RpcErrorClearInformation();
        assert_eq!(RpcErrorAddRecord(info(0, 111).as_ptr()), OK);
        let mut handle = Box::new([0u8; 24]);
        assert_eq!(RpcErrorStartEnumeration(handle.as_mut_ptr()), OK);
        let mut handle = std::thread::spawn(move || {
            let mut other = [0u8; 24];
            assert_eq!(
                RpcErrorStartEnumeration(other.as_mut_ptr()),
                ENTRY_NOT_FOUND
            );
            assert_eq!(RpcErrorAddRecord(info(0, 222).as_ptr()), OK);
            assert_eq!(RpcErrorStartEnumeration(other.as_mut_ptr()), OK);
            RpcErrorClearInformation();
            let mut out = info(0, 0);
            for (slot, status) in [(other.as_mut_ptr(), 222), (handle.as_mut_ptr(), 111)] {
                assert_eq!(RpcErrorGetNextRecord(slot, 0, out.as_mut_ptr()), OK);
                assert_eq!(field::<u32>(out.as_ptr() as usize, STATUS), Ok(status));
            }
            assert_eq!(RpcErrorEndEnumeration(other.as_mut_ptr()), OK);
            handle
        })
        .join()
        .unwrap();
        assert_eq!(
            RpcErrorGetNextRecord(handle.as_mut_ptr(), 0, info(0, 0).as_mut_ptr()),
            ENTRY_NOT_FOUND
        );
        assert_eq!(RpcErrorEndEnumeration(handle.as_mut_ptr()), OK);
        let mut second = [0u8; 24];
        assert_eq!(RpcErrorStartEnumeration(second.as_mut_ptr()), OK);
        RpcErrorClearInformation();
        assert_eq!(RpcErrorEndEnumeration(second.as_mut_ptr()), OK);
    }
}

#[test]
fn application_errors_follow_the_guest_thread_on_worker_handoff() {
    unsafe {
        RpcErrorClearInformation();
        assert_eq!(RpcErrorAddRecord(info(0, 111).as_ptr()), OK);
        let owner = thread::take_current_thread_context().unwrap();
        let migrated = owner.clone();
        let worker = std::thread::spawn(move || {
            let previous = thread::take_current_thread_context();
            thread::install_current_thread_context(Some(migrated));
            let mut handle = [0u8; 24];
            let slot = handle.as_mut_ptr();
            let started = RpcErrorStartEnumeration(slot);
            let mut out = info(0, 0);
            let read = RpcErrorGetNextRecord(slot, 0, out.as_mut_ptr());
            let ended = RpcErrorEndEnumeration(slot);
            let added = RpcErrorAddRecord(info(0, 222).as_ptr());
            thread::install_current_thread_context(previous);
            (
                started,
                read,
                ended,
                added,
                field::<u32>(out.as_ptr() as usize, STATUS),
            )
        })
        .join();
        thread::install_current_thread_context(Some(owner));
        assert_eq!(worker.unwrap(), (OK, OK, OK, OK, Ok(111)));
        let mut handle = [0u8; 24];
        let slot = handle.as_mut_ptr();
        assert_eq!(RpcErrorStartEnumeration(slot), OK);
        let mut out = info(0, 0);
        for status in [222, 111] {
            assert_eq!(RpcErrorGetNextRecord(slot, 0, out.as_mut_ptr()), OK);
            assert_eq!(field::<u32>(out.as_ptr() as usize, STATUS), Ok(status));
        }
        assert_eq!(RpcErrorEndEnumeration(slot), OK);
        RpcErrorClearInformation();
    }
}

#[test]
fn adopted_thread_cleanup_releases_its_chain_but_keeps_existing_snapshots() {
    unsafe {
        let (owner, mut handle) = std::thread::spawn(|| {
            let mut handle = Box::new([0u8; 24]);
            assert_eq!(RpcErrorAddRecord(info(0, 333).as_ptr()), OK);
            let id = thread::current_thread_object().unwrap().obj_id;
            assert_eq!(RpcErrorStartEnumeration(handle.as_mut_ptr()), OK);
            (id, handle)
        })
        .join()
        .unwrap();
        assert!(!thread::defer_lock(CHAINS.get().unwrap()).contains_key(&owner));
        let mut out = info(0, 0);
        assert_eq!(
            RpcErrorGetNextRecord(handle.as_mut_ptr(), 0, out.as_mut_ptr()),
            OK
        );
        assert_eq!(field::<u32>(out.as_ptr() as usize, STATUS), Ok(333));
        assert_eq!(RpcErrorEndEnumeration(handle.as_mut_ptr()), OK);
    }
}

#[test]
fn clear_and_empty_enumeration_do_not_adopt_an_unused_host_thread() {
    std::thread::spawn(|| unsafe {
        assert!(thread::current_thread_object().is_none());
        RpcErrorClearInformation();
        let mut handle = [0u8; 24];
        assert_eq!(
            RpcErrorStartEnumeration(handle.as_mut_ptr()),
            ENTRY_NOT_FOUND
        );
        assert!(thread::current_thread_object().is_none());
    })
    .join()
    .unwrap();
}

#[test]
fn overlapping_output_cannot_destroy_an_independent_enumeration() {
    unsafe {
        RpcErrorClearInformation();
        assert_eq!(RpcErrorAddRecord(info(0, 123).as_ptr()), OK);
        let mut handle = [0u8; 24];
        let first = handle.as_mut_ptr();
        let mut shared = info(0, 0);
        let out = shared.as_mut_ptr();
        let second = out.add(16);
        assert_eq!(RpcErrorStartEnumeration(first), OK);
        assert_eq!(RpcErrorStartEnumeration(second), OK);
        assert_eq!(RpcErrorStartEnumeration(second.sub(1)), INVALID_ARG);
        assert_eq!(RpcErrorStartEnumeration(second.add(23)), INVALID_ARG);
        RpcErrorClearInformation();
        let before = shared;
        assert_eq!(
            RpcErrorGetNumberOfRecords(first, second.add(1).cast()),
            INVALID_ARG
        );
        assert_eq!(RpcErrorGetNextRecord(first, 0, out), INVALID_ARG);
        assert_eq!(shared, before);

        for slot in [first, second] {
            let mut record = info(0, 0);
            assert_eq!(RpcErrorGetNextRecord(slot, 0, record.as_mut_ptr()), OK);
            assert_eq!(field::<u32>(record.as_ptr() as usize, STATUS), Ok(123));
            assert_eq!(RpcErrorEndEnumeration(slot), OK);
        }
    }
}

#[test]
fn saved_information_detaches_from_enumeration_and_owns_strings() {
    unsafe {
        RpcErrorClearInformation();
        let mut entry = info(1, 0x12345678);
        let mut original = *b"detached\0";
        parameter(entry.as_mut_ptr() as usize, 0, 1, original.as_ptr() as usize);
        assert_eq!(RpcErrorAddRecord(entry.as_ptr()), OK);
        original.fill(0);
        let mut handle = [0u8; 24];
        let slot = handle.as_mut_ptr();
        assert_eq!(RpcErrorStartEnumeration(slot), OK);
        let mut storage = [0x55u8; 10];
        let size = storage.as_mut_ptr().add(1).cast::<usize>();
        let mut data = std::ptr::dangling_mut();
        assert_eq!(RpcErrorSaveErrorInfo(slot, &mut data, slot.cast()), INVALID_ARG);
        assert_eq!(data, std::ptr::dangling_mut());
        assert_eq!(RpcErrorSaveErrorInfo(slot, &mut data, size), OK);
        let length = size.read_unaligned();
        assert_eq!((storage[0], storage[9]), (0x55, 0x55));
        assert!(length > 0 && !data.is_null());
        assert_eq!(RpcErrorEndEnumeration(slot), OK);
        RpcErrorClearInformation();
        for bad in [0, length - 1, length + 1, (1usize << 32) + length] {
            assert_eq!(RpcErrorLoadErrorInfo(data, bad, slot), INVALID_ARG);
            assert_eq!(handle, [0u8; 24]);
        }
        assert_eq!(RpcErrorLoadErrorInfo(data, length, slot), OK);
        assert!(crate::heap::free(data.cast()));
        let mut out = info(4, 0);
        assert_eq!(RpcErrorGetNextRecord(slot, 0, out.as_mut_ptr()), OK);
        assert_eq!(field::<u32>(out.as_ptr() as usize, STATUS), Ok(0x12345678));
        let text = field::<*const u8>(out.as_ptr() as usize, PARAMS + VALUE).unwrap();
        assert_eq!(binding::component(text).unwrap(), b"detached");
        assert_eq!(RpcErrorEndEnumeration(slot), OK);
    }
}

#[test]
fn local_manager_uses_a_distinct_chain_and_propagates_only_on_error() {
    unsafe {
        clear();
        let caller = info(0, 0x8123_4567);
        let manager = info(0, 0x8abc_0021);
        let child = info(0, 0x8080_5544);
        assert_eq!(add(caller.as_ptr()), OK);
        let mut token = [0usize; 3];
        assert_eq!(start(token.as_mut_ptr().cast()), OK);
        {
            let mut call = Dispatch::enter();
            call.propagate = true;
            assert_eq!(latest(), OK);
            assert_eq!(add(manager.as_ptr()), OK);
            {
                let mut nested = Dispatch::enter();
                nested.propagate = false;
                assert_eq!(latest(), OK);
                assert_eq!(add(child.as_ptr()), OK);
                assert_eq!(latest() as u32, 0x8080_5544);
            }
            assert_eq!(latest() as u32, 0x8abc_0021);
            call.succeeded();
        }
        assert_eq!(latest() as u32, 0x8123_4567);
        {
            let mut call = Dispatch::enter();
            call.propagate = true;
            assert_eq!(add(manager.as_ptr()), OK);
        }
        assert_eq!(latest() as u32, 0x8abc_0021);
        let mut output = info(0, 0);
        assert_eq!(next(token.as_mut_ptr().cast(), 0, output.as_mut_ptr()), OK);
        assert_eq!(&output[STATUS..STATUS + 4], &caller[STATUS..STATUS + 4]);
        assert_eq!(end(token.as_mut_ptr().cast()), OK);
        clear();
        assert_eq!(latest(), OK);
    }
}
