//! AT job metadata, delegated to the guest's existing mstask store.
//! No host job creation, command execution or remote scheduler calls.
//! Wine 12.0-rc2 dlls/netapi32/netapi32.c, include/lmat.h (Louis Lenders,
//! 2011, LGPL-2.1-or-later). Paging follows MS-TSCH NetrJobEnum, opnum 2.

use super::*;
use crate::misc::mstask::{self, AT_ENUM, AT_ENUM_CONTAINER, AT_INFO};
use crate::misc::mswsock::storage::{read, writable};
use crate::types::SYSTEMTIME;
use std::ptr::{null, null_mut};

const JOB_RUN_PERIODICALLY: u8 = 1;
const JOB_RUNS_TODAY: u8 = 4;
const JOB_ADD_CURRENT_DATE: u8 = 8;
const JOB_NONINTERACTIVE: u8 = 16;
const HEADER: usize = std::mem::size_of::<AT_ENUM>();

fn today(st: &SYSTEMTIME) -> DWORD {
    if (1..=31).contains(&st.wDay) {
        1 << (st.wDay - 1)
    } else {
        0
    }
}

fn flags(time: usize, month: DWORD, week: u8, flags: u8, now: &SYSTEMTIME) -> u8 {
    let ms = (((now.wHour as usize * 60 + now.wMinute as usize) * 60 + now.wSecond as usize)
        * 1000)
        + now.wMilliseconds as usize;
    let weekday = (now.wDayOfWeek as u32 + 6) % 7; // AT weeks start on Monday
    let scheduled =
        (month == 0 && week == 0) || month & today(now) != 0 || week & (1 << weekday) != 0;
    let mut output = flags & (JOB_RUN_PERIODICALLY | JOB_NONINTERACTIVE | 2);
    if scheduled && time > ms {
        output |= JOB_RUNS_TODAY;
    }
    output
}

pub unsafe extern "win64" fn NetScheduleJobAdd(
    server: LPCWSTR,
    input: *const u8,
    id: *mut DWORD,
) -> DWORD {
    if writable(id, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = super::local_request(server) {
        return code;
    }
    let Ok(mut info) = read(input.cast::<AT_INFO>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    if info.JobTime >= 86_400_000
        || info.DaysOfMonth & (1 << 31) != 0
        || info.DaysOfWeek & 0x80 != 0
        || info.Flags & !(JOB_RUN_PERIODICALLY | JOB_ADD_CURRENT_DATE | JOB_NONINTERACTIVE) != 0
        || info.Command.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    // Stage a bounded, owned copy. The scheduler stores only this metadata.
    let Ok(command) =
        crate::kernel32::memory::read_terminated_text(info.Command as usize, true, 260)
    else {
        return ERROR_INVALID_PARAMETER;
    };
    if command.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut command: Vec<u16> = command.encode_utf16().chain([0]).collect();
    info.Command = command.as_mut_ptr();
    if info.Flags & JOB_ADD_CURRENT_DATE != 0 {
        let mut now = SYSTEMTIME::default();
        crate::kernel32::time::GetLocalTime(&mut now);
        info.DaysOfMonth |= today(&now);
        info.Flags &= !JOB_ADD_CURRENT_DATE;
    }
    mstask::NetrJobAdd(null(), &info, id)
}

pub unsafe extern "win64" fn NetScheduleJobDel(
    server: LPCWSTR,
    first: DWORD,
    last: DWORD,
) -> DWORD {
    if let Err(code) = super::local_request(server) {
        return code;
    }
    mstask::NetrJobDel(null(), first, last)
}

pub unsafe extern "win64" fn NetScheduleJobGetInfo(
    server: LPCWSTR,
    id: DWORD,
    output: *mut *mut u8,
) -> DWORD {
    if writable(output, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    output.write_unaligned(null_mut());
    if let Err(code) = super::local_request(server) {
        return code;
    }
    let mut ptr: *mut AT_INFO = null_mut();
    let status = mstask::NetrJobGetInfo(null(), id, &mut ptr);
    if status == NERR_SUCCESS {
        let mut now = SYSTEMTIME::default();
        crate::kernel32::time::GetLocalTime(&mut now);
        let mut info = ptr.read_unaligned();
        info.Flags = flags(
            info.JobTime,
            info.DaysOfMonth,
            info.DaysOfWeek,
            info.Flags,
            &now,
        );
        ptr.write_unaligned(info);
        output.write_unaligned(ptr.cast());
    }
    status
}

struct Snapshot(*mut AT_ENUM);
impl Drop for Snapshot {
    fn drop(&mut self) {
        unsafe {
            NetApiBufferFree(self.0.cast());
        }
    }
}

pub unsafe extern "win64" fn NetScheduleJobEnum(
    server: LPCWSTR,
    output: *mut *mut u8,
    maximum: DWORD,
    count: *mut DWORD,
    total: *mut DWORD,
    resume: *mut DWORD,
) -> DWORD {
    if writable(output, 1).is_err()
        || writable(count, 1).is_err()
        || writable(total, 1).is_err()
        || (!resume.is_null() && writable(resume, 1).is_err())
    {
        return ERROR_INVALID_PARAMETER;
    }
    let start = if resume.is_null() {
        0
    } else {
        resume.read_unaligned() as usize
    };
    output.write_unaligned(null_mut());
    count.write_unaligned(0);
    total.write_unaligned(0);
    if let Err(code) = super::local_request(server) {
        return code;
    }
    let mut source: AT_ENUM_CONTAINER = std::mem::zeroed();
    let mut all = 0;
    let status = mstask::NetrJobEnum(
        null(),
        &mut source,
        MAX_PREFERRED_LENGTH,
        &mut all,
        null_mut(),
    );
    if status != NERR_SUCCESS {
        return status;
    }
    let _snapshot = Snapshot(source.Buffer);
    let available = (source.EntriesRead as usize).saturating_sub(start);
    if available == 0 {
        if !resume.is_null() {
            resume.write_unaligned(0);
        }
        return NERR_SUCCESS;
    }
    let limit = if maximum == MAX_PREFERRED_LENGTH {
        (HEADER + 132).saturating_mul(all as usize)
    } else {
        maximum as usize & !1
    }
    .clamp(HEADER + 520, 65536);
    let mut rows = Vec::new();
    let mut size = 0;
    let mut now = SYSTEMTIME::default();
    crate::kernel32::time::GetLocalTime(&mut now);
    for i in start..source.EntriesRead as usize {
        let mut item = source.Buffer.add(i).read_unaligned();
        let command = read_wide_z(item.Command, 4096);
        let needed = HEADER + wstr_bytes(&command);
        if size + needed > limit {
            break;
        }
        item.Flags = flags(
            item.JobTime,
            item.DaysOfMonth,
            item.DaysOfWeek,
            item.Flags,
            &now,
        );
        rows.push((item, command));
        size += needed;
    }
    total.write_unaligned(available as DWORD);
    if rows.is_empty() {
        return NERR_BUF_TOO_SMALL;
    }
    let mut pack = match NetBufPacker::alloc(size, rows.len() * HEADER) {
        Ok(pack) => pack,
        Err(code) => return code,
    };
    let written = rows.len();
    for (i, (mut item, command)) in rows.into_iter().enumerate() {
        item.Command = pack.push_wstr(&command);
        pack.base().cast::<AT_ENUM>().add(i).write_unaligned(item);
    }
    let result = pack.publish(output);
    if result != NERR_SUCCESS {
        return result;
    }
    count.write_unaligned(written as DWORD);
    let more = written < available;
    if !resume.is_null() {
        resume.write_unaligned(if more { (start + written) as DWORD } else { 0 });
    }
    if more {
        ERROR_MORE_DATA
    } else {
        NERR_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weekday_mask_uses_monday_first_and_excludes_elapsed_jobs() {
        let now = SYSTEMTIME {
            wDay: 2,
            wDayOfWeek: 0,
            wHour: 1,
            ..Default::default()
        };
        assert_eq!(flags(3_600_001, 0, 64, 1, &now), 1 | JOB_RUNS_TODAY);
        assert_eq!(flags(3_600_001, 0, 1, 1, &now), 1);
        assert_eq!(flags(3_600_000, 2, 0, 1, &now), 1);
        assert_eq!(flags(3_600_001, 2, 0, 1, &now), 1 | JOB_RUNS_TODAY);
    }

    #[test]
    fn at_metadata_is_shared_with_mstask_and_resumes_on_record_boundaries() {
        unsafe {
            // Inert, process-only metadata. No operating system task, file
            // or command is created or run.
            let text = "x".repeat(200);
            let mut marker: Vec<_> = text.encode_utf16().chain([0]).collect();
            let mut info = AT_INFO {
                JobTime: 86_400_000,
                DaysOfMonth: 1,
                DaysOfWeek: 0,
                Flags: 16,
                _pad: 0,
                Command: marker.as_mut_ptr(),
            };
            let input = &raw mut info;
            let mut id = 0x5a5a5a5a;
            assert_eq!(
                NetScheduleJobAdd(null(), input.cast(), &mut id),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(id, 0x5a5a5a5a);
            info.JobTime = 1;
            assert_eq!(info.JobTime, 1);
            assert_eq!(NetScheduleJobAdd(null(), input.cast(), &mut id), 0);
            let mut second = 0;
            assert_eq!(mstask::NetrJobAdd(null(), &info, &mut second), 0);
            let mut output = null_mut();
            assert_eq!(NetScheduleJobGetInfo(null(), second, &mut output), 0);
            let saved = output.cast::<AT_INFO>().read_unaligned();
            assert_eq!(read_wide_z(saved.Command, 260), text);
            assert_eq!(saved.JobTime, 1);
            assert_eq!(NetApiBufferFree(output.cast()), 0);
            let (mut count, mut total, mut resume) = (0, 0, 0);
            for (wanted, remaining, code) in [(id, 2, ERROR_MORE_DATA), (second, 1, 0)] {
                assert_eq!(
                    NetScheduleJobEnum(null(), &mut output, 1, &mut count, &mut total, &mut resume),
                    code
                );
                assert_eq!((count, total), (1, remaining));
                let entry = output.cast::<AT_ENUM>().read_unaligned();
                assert_eq!(entry.JobId, wanted);
                assert_eq!(read_wide_z(entry.Command, 260), text);
                assert_eq!(NetApiBufferFree(output.cast()), 0);
            }
            assert_eq!(resume, 0);
            assert_eq!(
                NetScheduleJobDel(null(), second, id),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(NetScheduleJobDel(null(), id, second), 0);
            assert_eq!(NetScheduleJobGetInfo(null(), id, &mut output), 0xede);
            assert!(output.is_null());
        }
    }
}
