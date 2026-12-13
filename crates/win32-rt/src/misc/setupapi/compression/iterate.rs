//! Cabinet metadata callbacks. Adapted from Wine 12.0-rc2
//! dlls/setupapi/setupcab.c (Copyright 2003 Gregory M. Turner).
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::kernel32::string::mb_to_wide;

const SPFILENOTIFY_CABINETINFO: u32 = 0x10;
const SPFILENOTIFY_FILEINCABINET: u32 = 0x11;
const FILEOP_DOIT: u32 = 1;
const ERROR_BAD_PATHNAME: u32 = 161;

#[repr(C)]
struct CabinetInfo<T> {
    path: *const T,
    next: *const T,
    disk: *const T,
    set_id: u16,
    number: u16,
}

#[repr(C)]
struct FileInCabinet<T> {
    name: *const T,
    size: u32,
    error: u32,
    date: u16,
    time: u16,
    attributes: u16,
    target: [T; 260],
}

const _: () = {
    assert!(std::mem::size_of::<CabinetInfo<u16>>() == 32);
    assert!(std::mem::size_of::<FileInCabinet<u16>>() == 544);
    assert!(std::mem::size_of::<FileInCabinet<u8>>() == 288);
    assert!(std::mem::offset_of!(FileInCabinet<u16>, target) == 22);
};

trait MemberName: Unit + PartialEq {
    fn from_entry(entry: &CabinetEntry) -> Result<Vec<Self>, u32>;
}

impl MemberName for u8 {
    fn from_entry(entry: &CabinetEntry) -> Result<Vec<Self>, u32> {
        Ok(entry.name.clone())
    }
}

impl MemberName for u16 {
    fn from_entry(entry: &CabinetEntry) -> Result<Vec<Self>, u32> {
        let code_page = if entry.attributes & 0x80 != 0 {
            65001
        } else {
            0
        };
        unsafe { mb_to_wide(code_page, 0, &entry.name) }
    }
}

unsafe fn iterate<T: MemberName>(
    path: *const T,
    reserved: u32,
    callback: usize,
    context: LPVOID,
) -> Result<(), u32> {
    if reserved != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let source = T::input(path).ok_or(ERROR_INVALID_PARAMETER)?;
    if source.is_empty() {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    let absolute = crate::path::absolute(&source);
    let mut original = T::encode(&source);
    if original.len() >= 260 || T::encode(&absolute).len() >= 260 {
        return Err(ERROR_BAD_PATHNAME);
    }
    original.push(T::default());
    let mut parent = T::encode(&absolute[..absolute.rfind('\\').map_or(0, |n| n + 1)]);
    parent.push(T::default());

    let (info, files) = {
        let file = Source::open(absolute)?;
        file.directory(file.size()?, "SetupIterateCabinet")?
    };
    // Windows validates the cabinet first, even if no callback was supplied.
    if callback == 0 {
        return Err(ERROR_INVALID_DATA);
    }
    let notify = |event: u32, first: usize, second: usize| {
        crate::call_guest8(
            callback,
            context as u64,
            event as u64,
            first as u64,
            second as u64,
            0,
            0,
            0,
            0,
        ) as u32
    };
    // The single-cabinet reader rejects continuations. CabinetFile and
    // DiskName name the *next* volume, so both are empty on this volume.
    let empty = T::default();
    let cabinet = CabinetInfo {
        path: parent.as_ptr(),
        next: &empty,
        disk: &empty,
        set_id: info.setID,
        number: info.iCabinet,
    };
    notify(
        SPFILENOTIFY_CABINETINFO,
        std::ptr::addr_of!(cabinet) as usize,
        0,
    );
    for (index, entry) in files.into_iter().enumerate() {
        let mut name = T::from_entry(&entry)?;
        name.push(T::default());
        let mut member = FileInCabinet {
            name: name.as_ptr(),
            size: entry.size,
            error: 0,
            date: entry.date,
            time: entry.time,
            attributes: entry.attributes,
            target: [T::default(); 260],
        };
        let operation = notify(
            SPFILENOTIFY_FILEINCABINET,
            std::ptr::addr_of_mut!(member) as usize,
            original.as_ptr() as usize,
        );
        // Wine skips a member unless the callback explicitly requests
        // extraction. Never report FILEEXTRACTED without actually writing.
        if operation == FILEOP_DOIT {
            if member.target[0] == T::default() {
                return Err(ERROR_PATH_NOT_FOUND);
            }
            if !member.target.contains(&T::default()) {
                return Err(ERROR_BAD_PATHNAME);
            }
            log::warn!(
                "SetupIterateCabinet refused FILEOP_DOIT for member {index} ({} bytes)",
                entry.size
            );
            return Err(ERROR_NOT_SUPPORTED);
        }
    }
    Ok(())
}

fn result(status: Result<(), u32>) -> BOOL {
    match status {
        Ok(()) => TRUE,
        Err(code) => {
            set_err(code);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn SetupIterateCabinetA(
    path: LPCSTR,
    reserved: u32,
    callback: usize,
    context: LPVOID,
) -> BOOL {
    result(iterate(path, reserved, callback, context))
}

pub unsafe extern "win64" fn SetupIterateCabinetW(
    path: LPCWSTR,
    reserved: u32,
    callback: usize,
    context: LPVOID,
) -> BOOL {
    result(iterate(path, reserved, callback, context))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::cabinet::tests::test_cabinet;
    use crate::misc::setupapi::file_sections::tests::TestMount;
    use crate::strings::{from_ansi, from_wide};

    #[derive(Clone, Copy)]
    struct State {
        source: LPCWSTR,
        records: u32,
        valid: bool,
        target_length: Option<usize>,
    }

    unsafe extern "win64" fn callback(
        context: u64,
        event: u64,
        first: u64,
        second: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let out = context as *mut State;
        let mut state = out.read_unaligned();
        let mut result = 0;
        let source = from_wide(state.source);
        match event as u32 {
            SPFILENOTIFY_CABINETINFO => {
                let header = (first as *const CabinetInfo<u16>).read_unaligned();
                state.valid &= state.records == 0
                    && second == 0
                    && from_wide(header.path) == source.trim_end_matches("a.cab")
                    && from_wide(header.next).is_empty()
                    && from_wide(header.disk).is_empty()
                    && (header.set_id, header.number) == (12, 0);
            }
            SPFILENOTIFY_FILEINCABINET => {
                let file = first as *mut FileInCabinet<u16>;
                let mut member = file.read_unaligned();
                let expected = if state.records == 1 { "α" } else { "two" };
                state.valid &= from_wide(member.name) == expected
                    && from_wide(second as LPCWSTR) == source
                    && (member.size, member.error) == (4, 0)
                    && member.target.iter().all(|v| *v == 0)
                    && (state.records != 1
                        || (member.date, member.time, member.attributes) == (0x582c, 0x7314, 0xa0));
                if let Some(length) = state.target_length {
                    for c in member.target.iter_mut().take(length) {
                        *c = b'x' as u16;
                    }
                    file.write_unaligned(member);
                    result = FILEOP_DOIT as u64;
                } else {
                    result = 2; // FILEOP_SKIP
                }
            }
            _ => state.valid = false,
        }
        state.records += 1;
        out.write_unaligned(state);
        result
    }

    unsafe extern "win64" fn ansi_callback(
        context: u64,
        event: u64,
        first: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        if event as u32 == SPFILENOTIFY_FILEINCABINET {
            let entry = (first as *const FileInCabinet<u8>).read_unaligned();
            let seen = context as *mut u32;
            let index = seen.read_unaligned();
            let expected = if index == 0 { "α" } else { "two" };
            if from_ansi(entry.name) == expected && entry.target[0] == 0 {
                seen.write_unaligned(index + 1);
            }
        }
        2
    }

    #[test]
    fn iteration_reports_real_dos_fields_and_skips_without_writing() {
        let mut mount = TestMount::new();
        let mut cab = test_cabinet(&["α".as_bytes(), b"two"]);
        cab[32..34].copy_from_slice(&12u16.to_le_bytes());
        cab[54..60].copy_from_slice(&[0x2c, 0x58, 0x14, 0x73, 0xa0, 0]);
        let path = mount.write("a.cab", &cab);
        let source = to_wide_z(&path);
        let mut state = State {
            source: source.as_ptr(),
            records: 0,
            valid: true,
            target_length: None,
        };
        let cb = callback as *const () as usize;
        unsafe {
            let ctx = std::ptr::from_mut(&mut state).cast();
            assert_eq!(SetupIterateCabinetW(source.as_ptr(), 0, cb, ctx), TRUE);
            assert!(state.valid);
            assert_eq!(state.records, 3);
            for (length, code) in [
                (0, ERROR_PATH_NOT_FOUND),
                (260, ERROR_BAD_PATHNAME),
                (1, ERROR_NOT_SUPPORTED),
            ] {
                state.records = 0;
                state.target_length = Some(length);
                assert_eq!(SetupIterateCabinetW(source.as_ptr(), 0, cb, ctx), FALSE);
                assert_eq!(last_error(), code);
                assert!(state.valid);
                // FILEEXTRACTED and subsequent file notifications must not
                // be sent for a rejected extraction.
                assert_eq!(state.records, 2);
            }
            let split = to_wide_z(&mount.write("first.cab", &super::super::tests::split_cabinet()));
            assert_eq!(SetupIterateCabinetW(split.as_ptr(), 0, cb, ctx), FALSE);
            assert_eq!(last_error(), ERROR_NOT_SUPPORTED);
            assert_eq!(state.records, 2);
            let ansi = format!("{path}\0");
            let mut count = 0u32;
            assert_eq!(
                SetupIterateCabinetA(
                    ansi.as_ptr(),
                    0,
                    ansi_callback as *const () as usize,
                    std::ptr::from_mut(&mut count).cast()
                ),
                TRUE
            );
            assert_eq!(count, 2);
            assert_eq!(SetupIterateCabinetW(source.as_ptr(), 0, 0, NULL), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_DATA);
            let bad = to_wide_z(&mount.write("not-a.cab", b""));
            assert_eq!(SetupIterateCabinetW(bad.as_ptr(), 0, cb, ctx), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_DATA);
            assert_eq!(state.records, 2);
        }
    }
}
