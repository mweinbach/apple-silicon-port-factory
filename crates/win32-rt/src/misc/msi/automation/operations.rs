// SPDX-License-Identifier: LGPL-2.1-or-later
// Automation methods and MSI value conversions adapted from Wine 12.0-rc2
// dlls/msi/{automation.c,msiserver.idl}, copyright 2007 Misha Koshelev and
// Mike McCormack. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Each call uses the same native handles, validation and guest storage as
//! msi.dll. Do not hold an Automation or MSI state lock over event dispatch.

use super::*;
use crate::kernel32::time;
use dispatch::Args;

fn ok(status: u32) -> Call<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(DISP_E_EXCEPTION)
    }
}

fn done(status: u32) -> Call<Output> {
    ok(status)?;
    Ok(Output::Void)
}

unsafe fn object(kind: Kind, h: MSIHANDLE) -> Call<Output> {
    if h == 0 {
        return Err(DISP_E_EXCEPTION);
    }
    Ok(Output::Object(allocate(kind, h, null_mut())))
}

fn string(mut call: impl FnMut(LPWSTR, *mut u32) -> u32) -> Call<Output> {
    let mut text = vec![0u16; 128];
    let mut n = text.len() as u32;
    let mut status = call(text.as_mut_ptr(), &mut n);
    if status == ERROR_MORE_DATA {
        n = n.checked_add(1).ok_or(E_OUTOFMEMORY)?;
        if n > 16 * 1024 * 1024 {
            return Err(E_OUTOFMEMORY);
        }
        text.resize(n as usize, 0);
        status = call(text.as_mut_ptr(), &mut n);
    }
    ok(status)?;
    if n as usize >= text.len() {
        return Err(DISP_E_EXCEPTION);
    }
    text.truncate(n as usize);
    Ok(Output::Text(text))
}

pub(super) unsafe fn run(this: Interface, id: i32, args: &Args) -> Call<Output> {
    let object = ComObj::inner(this);
    let h = object.handle;
    if h != 0 {
        // MsiCloseAllHandles may have invalidated a live dispatch object.
        let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        if !state.handles.contains_key(&h) {
            return Err(DISP_E_EXCEPTION);
        }
    }
    match object.kind {
        Kind::Installer => installer(this, id, args),
        Kind::Session => session(h, object.installer, id, args),
        Kind::Database => database(h, id, args),
        Kind::View => view(h, id, args),
        Kind::Record => record(h, id, args),
        Kind::Summary => summary(h, id, args),
        Kind::StringList => lists::run(this, id, args),
    }
}

unsafe fn installer(this: Interface, id: i32, args: &Args) -> Call<Output> {
    let mut h = 0;
    match id {
        1 => object(Kind::Record, MsiCreateRecord(args.int(0)? as u32)),
        2 | 3 => {
            if id == 2 {
                let path = match args.ty(0) {
                    VT_BSTR => args.text(0)?,
                    VT_DISPATCH => {
                        to_wide_z(&format!("#{}", args.handle(0, Kind::Database, false)?))
                    }
                    _ => return Err(args.mismatch(0)),
                };
                ok(MsiOpenPackageExW(
                    path.as_ptr(),
                    args.optional_int(1)? as u32,
                    &mut h,
                ))?;
            } else {
                ok(MsiOpenProductW(args.text(0)?.as_ptr(), &mut h))?;
            }
            // One active Automation session per process. Reserve it before
            // publishing the object, independently of direct MSI handles.
            if ACTIVE_SESSION
                .compare_exchange(0, h, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                MsiCloseHandle(h);
                return Err(DISP_E_EXCEPTION);
            }
            Ok(Output::Object(allocate(Kind::Session, h, this)))
        }
        4 => {
            let name = args.text(0)?;
            let output;
            let mode = if args.ty(1) == VT_BSTR {
                output = args.text(1)?;
                output.as_ptr()
            } else {
                // The native parameter overloads MAKEINTRESOURCE and a
                // path. Never reinterpret an untrusted integer as a pointer.
                let mode = u16::try_from(args.int(1)?).map_err(|_| DISP_E_EXCEPTION)?;
                mode as usize as LPCWSTR
            };
            ok(MsiOpenDatabaseW(name.as_ptr(), mode, &mut h))?;
            object(Kind::Database, h)
        }
        5 => open_summary(0, args.text(0)?.as_ptr(), args.optional_int(1)?),
        6 if args.put => {
            let level = args.int(0)? as u32;
            if MsiSetInternalUI(level, null_mut()) == INSTALLUILEVEL_NOCHANGE {
                return Err(DISP_E_EXCEPTION);
            }
            Ok(Output::Void)
        }
        6 => Ok(Output::Number(
            MsiSetInternalUI(INSTALLUILEVEL_NOCHANGE, null_mut()) as i32,
        )),
        7 => {
            let mode = args.text(0)?;
            let file = args.text(1)?;
            done(logging::automation(
                &String::from_utf16_lossy(&mode[..mode.len() - 1]),
                String::from_utf16_lossy(&file[..file.len() - 1]),
            ))
        }
        9 => {
            let mut d = DLLVERSIONINFO {
                cbSize: std::mem::size_of::<DLLVERSIONINFO>() as u32,
                ..Default::default()
            };
            let hr = DllGetVersion(&mut d);
            if hr < 0 {
                return Err(hr);
            }
            let version = format!(
                "{}.{}.{}.{}",
                d.dwMajorVersion, d.dwMinorVersion, d.dwBuildNumber, d.dwPlatformID
            );
            Ok(Output::Text(version.encode_utf16().collect()))
        }
        10 => {
            let handle = MsiGetLastErrorRecord();
            if handle == 0 {
                Ok(Output::Object(null_mut()))
            } else {
                object(Kind::Record, handle)
            }
        }
        11 => registry::read(args),
        12 => registry::environment(args),
        13 => Ok(Output::Number(
            crate::kernel32::file::GetFileAttributesW(args.text(0)?.as_ptr()) as i32,
        )),
        15 => {
            let path = args.text(0)?;
            let name = String::from_utf16(&path[..path.len() - 1]).map_err(|_| args.mismatch(0))?;
            let size = storage::Location::open(&name, false)
                .and_then(|location| location.read_file())
                .and_then(|file| file.metadata().ok())
                .ok_or(DISP_E_EXCEPTION)?
                .len();
            Ok(Output::Number(
                i32::try_from(size).map_err(|_| DISP_E_EXCEPTION)?,
            ))
        }
        16 => {
            let file = args.text(0)?;
            if !args.absent(1) && args.boolean(1)? {
                string(|p, n| MsiGetFileVersionW(file.as_ptr(), null_mut(), null_mut(), p, n))
            } else {
                string(|p, n| MsiGetFileVersionW(file.as_ptr(), p, n, null_mut(), null_mut()))
            }
        }
        17 => Ok(Output::Number(MsiQueryProductStateW(
            args.text(0)?.as_ptr(),
        ))),
        18 | 41 => {
            let code = args.text(0)?;
            let attr = args.text(1)?;
            if id == 18 {
                string(|p, n| MsiGetProductInfoW(code.as_ptr(), attr.as_ptr(), p, n))
            } else {
                string(|p, n| MsiGetPatchInfoW(code.as_ptr(), attr.as_ptr(), p, n))
            }
        }
        23 | 33..=40 => lists::lookup(id, args),
        24 => Ok(Output::Number(MsiQueryFeatureStateW(
            args.text(0)?.as_ptr(),
            args.text(1)?.as_ptr(),
        ))),
        25 => {
            let product = args.text(0)?;
            let feature = args.text(1)?;
            // Installer.UseFeature accepts only msiInstallModeNoDetection.
            let mode = args.int(2)?;
            if mode != -2
                || MsiUseFeatureExW(product.as_ptr(), feature.as_ptr(), mode as u32, 0) < 0
            {
                return Err(DISP_E_EXCEPTION);
            }
            Ok(Output::Void)
        }
        26 | 27 => {
            let mut count = 0;
            let mut date = 0;
            ok(MsiGetFeatureUsageW(
                args.text(0)?.as_ptr(),
                args.text(1)?.as_ptr(),
                &mut count,
                &mut date,
            ))?;
            if id == 26 {
                return Ok(Output::Number(count as i32));
            }
            let mut value = 0.0;
            if oleaut32::DosDateTimeToVariantTime(date, 0, &mut value) == 0 {
                return Err(DISP_E_EXCEPTION);
            }
            Ok(Output::Date(value))
        }
        31 => {
            let product = args.text(0)?;
            let component = args.text(1)?;
            string(
                |p, n| match MsiGetComponentPathW(product.as_ptr(), component.as_ptr(), p, n) {
                    INSTALLSTATE_LOCAL | INSTALLSTATE_SOURCE => ERROR_SUCCESS,
                    INSTALLSTATE_MOREDATA => ERROR_MORE_DATA,
                    _ => ERROR_FUNCTION_FAILED,
                },
            )
        }
        46 => {
            let mut product = [0u16; 39];
            let mut feature = [0u16; 39];
            let mut component = [0u16; 39];
            ok(MsiGetShortcutTargetW(
                args.text(0)?.as_ptr(),
                product.as_mut_ptr(),
                feature.as_mut_ptr(),
                component.as_mut_ptr(),
            ))?;
            output_record(3, |h, field| {
                let text = match field {
                    1 => &product,
                    2 => &feature,
                    _ => &component,
                };
                MsiRecordSetStringW(h, field, text.as_ptr())
            })
        }
        47 => {
            let mut hash = MSIFILEHASHINFO {
                dwFileHashInfoSize: std::mem::size_of::<MSIFILEHASHINFO>() as u32,
                dwData: [0; 4],
            };
            ok(MsiGetFileHashW(
                args.text(0)?.as_ptr(),
                args.int(1)? as u32,
                &mut hash,
            ))?;
            output_record(4, |h, field| {
                MsiRecordSetInteger(h, field, hash.dwData[field as usize - 1] as i32)
            })
        }
        _ => Err(DISP_E_MEMBERNOTFOUND),
    }
}

unsafe fn output_record(fields: u32, mut set: impl FnMut(MSIHANDLE, u32) -> u32) -> Call<Output> {
    let h = MsiCreateRecord(fields);
    if h == 0 {
        return Err(DISP_E_EXCEPTION);
    }
    for field in 1..=fields {
        if set(h, field) != ERROR_SUCCESS {
            MsiCloseHandle(h);
            return Err(DISP_E_EXCEPTION);
        }
    }
    object(Kind::Record, h)
}

unsafe fn record(h: MSIHANDLE, id: i32, args: &Args) -> Call<Output> {
    match id {
        0 => Ok(Output::Number(MsiRecordGetFieldCount(h) as i32)),
        1 if args.put => done(MsiRecordSetStringW(
            h,
            args.int(0)? as u32,
            args.text(1)?.as_ptr(),
        )),
        1 => {
            let field = args.int(0)? as u32;
            string(|p, n| MsiRecordGetStringW(h, field, p, n))
        }
        2 if args.put => done(MsiRecordSetInteger(h, args.int(0)? as u32, args.int(1)?)),
        2 => Ok(Output::Number(MsiRecordGetInteger(h, args.int(0)? as u32))),
        3 => done(MsiRecordSetStreamW(
            h,
            args.int(0)? as u32,
            args.text(1)?.as_ptr(),
        )),
        4 => read_stream(h, args.int(0)? as u32, args.int(1)?, args.int(2)?),
        5 => Ok(Output::Number(
            MsiRecordDataSize(h, args.int(0)? as u32) as i32
        )),
        6 => Ok(Output::Bool(
            MsiRecordIsNull(h, args.int(0)? as u32) != FALSE,
        )),
        7 => done(MsiRecordClearData(h)),
        8 => string(|p, n| MsiFormatRecordW(0, h, p, n)),
        _ => Err(DISP_E_MEMBERNOTFOUND),
    }
}

unsafe fn read_stream(h: MSIHANDLE, field: u32, length: i32, format: i32) -> Call<Output> {
    if !(0..=3).contains(&format) || length < 0 || (format == 0 && !(1..=4).contains(&length)) {
        return Err(DISP_E_EXCEPTION);
    }
    if field > MsiRecordGetFieldCount(h) || MsiRecordIsNull(h, field) != FALSE {
        return Ok(Output::Void);
    }
    let mut available = 0;
    ok(MsiRecordReadStream(h, field, null_mut(), &mut available))?;
    let mut n = available.min(length as u32);
    if n > 32 * 1024 * 1024 {
        return Err(E_OUTOFMEMORY);
    }
    let mut bytes = vec![0u8; n as usize];
    ok(MsiRecordReadStream(h, field, bytes.as_mut_ptr(), &mut n))?;
    bytes.truncate(n as usize);
    let text = match format {
        0 => {
            let mut little = [0u8; 4];
            little[..bytes.len()].copy_from_slice(&bytes);
            return Ok(Output::Number(i32::from_le_bytes(little)));
        }
        1 => bytes.into_iter().map(u16::from).collect(),
        2 => crate::kernel32::string::mb_to_wide(0, 0, &bytes).map_err(|_| DISP_E_EXCEPTION)?,
        3 => bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect(),
        _ => return Err(DISP_E_EXCEPTION),
    };
    Ok(Output::Text(text))
}

unsafe fn database(h: MSIHANDLE, id: i32, args: &Args) -> Call<Output> {
    let mut value = 0;
    match id {
        1 => Ok(Output::Number(MsiGetDatabaseState(h))),
        2 => open_summary(h, null(), args.optional_int(0)?),
        3 => {
            ok(MsiDatabaseOpenViewW(h, args.text(0)?.as_ptr(), &mut value))?;
            object(Kind::View, value)
        }
        4 => done(MsiDatabaseCommit(h)),
        5 => {
            ok(MsiDatabaseGetPrimaryKeysW(
                h,
                args.text(0)?.as_ptr(),
                &mut value,
            ))?;
            object(Kind::Record, value)
        }
        6 => done(MsiDatabaseImportW(
            h,
            args.text(0)?.as_ptr(),
            args.text(1)?.as_ptr(),
        )),
        7 => done(MsiDatabaseExportW(
            h,
            args.text(0)?.as_ptr(),
            args.text(1)?.as_ptr(),
            args.text(2)?.as_ptr(),
        )),
        8 => done(MsiDatabaseMergeW(
            h,
            args.handle(0, Kind::Database, false)?,
            args.text(1)?.as_ptr(),
        )),
        9 => {
            let reference = args.handle(0, Kind::Database, false)?;
            let file = args.text(1)?;
            const ERROR_NO_DATA: u32 = 232;
            match MsiDatabaseGenerateTransformW(h, reference, file.as_ptr(), 0, 0) {
                ERROR_SUCCESS => Ok(Output::Bool(true)),
                ERROR_NO_DATA => Ok(Output::Bool(false)),
                _ => Err(DISP_E_EXCEPTION),
            }
        }
        10 => done(MsiDatabaseApplyTransformW(
            h,
            args.text(0)?.as_ptr(),
            args.optional_int(1)?,
        )),
        12 => Ok(Output::Number(MsiDatabaseIsTablePersistentW(
            h,
            args.text(0)?.as_ptr(),
        ))),
        13 => done(MsiCreateTransformSummaryInfoW(
            h,
            args.handle(0, Kind::Database, false)?,
            args.text(1)?.as_ptr(),
            args.int(2)?,
            args.int(3)?,
        )),
        _ => Err(DISP_E_MEMBERNOTFOUND),
    }
}

unsafe fn view(h: MSIHANDLE, id: i32, args: &Args) -> Call<Output> {
    let mut result = 0;
    match id {
        1 => done(MsiViewExecute(h, args.handle(0, Kind::Record, true)?)),
        2 => match MsiViewFetch(h, &mut result) {
            ERROR_NO_MORE_ITEMS => Ok(Output::Object(null_mut())),
            ERROR_SUCCESS => object(Kind::Record, result),
            _ => Err(DISP_E_EXCEPTION),
        },
        3 => done(MsiViewModify(
            h,
            args.int(0)?,
            args.handle(1, Kind::Record, false)?,
        )),
        4 => done(MsiViewClose(h)),
        5 => {
            ok(MsiViewGetColumnInfo(h, args.int(0)? as u32, &mut result))?;
            object(Kind::Record, result)
        }
        6 => {
            let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
            let Some(MsiObject::View(view)) = state.handles.get_mut(&h) else {
                return Err(DISP_E_EXCEPTION);
            };
            Ok(Output::Text(
                view.automation_error().encode_utf16().collect(),
            ))
        }
        _ => Err(DISP_E_MEMBERNOTFOUND),
    }
}

fn action(status: u32) -> Call<Output> {
    let result = match status {
        1626 => 0, // ERROR_FUNCTION_NOT_CALLED
        ERROR_SUCCESS => 1,
        1602 => 2, // ERROR_INSTALL_USEREXIT
        1603 => 3, // ERROR_INSTALL_FAILURE
        1604 => 4, // ERROR_INSTALL_SUSPEND
        ERROR_MORE_DATA => 5,
        ERROR_INVALID_HANDLE_STATE => 6,
        ERROR_INVALID_DATA => 7,
        _ => return Err(DISP_E_EXCEPTION),
    };
    Ok(Output::Number(result))
}

unsafe fn session(h: MSIHANDLE, installer: Interface, id: i32, args: &Args) -> Call<Output> {
    match id {
        1 => {
            ComObj::add_ref(installer);
            Ok(Output::Object(installer))
        }
        2 if args.put => done(MsiSetPropertyW(
            h,
            args.text(0)?.as_ptr(),
            args.text(1)?.as_ptr(),
        )),
        2 | 21 => {
            let name = args.text(0)?;
            if id == 2 {
                string(|p, n| MsiGetPropertyW(h, name.as_ptr(), p, n))
            } else {
                string(|p, n| MsiGetProductPropertyW(h, name.as_ptr(), p, n))
            }
        }
        3 => Ok(Output::Number(i32::from(MsiGetLanguage(h)))),
        4 if args.put => done(MsiSetMode(h, args.int(0)?, i32::from(args.boolean(1)?))),
        4 => Ok(Output::Bool(MsiGetMode(h, args.int(0)?) != FALSE)),
        5 => object(Kind::Database, MsiGetActiveDatabase(h)),
        7 if args.put => done(MsiSetTargetPathW(
            h,
            args.text(0)?.as_ptr(),
            args.text(1)?.as_ptr(),
        )),
        6 | 7 => {
            let name = args.text(0)?;
            if id == 6 {
                string(|p, n| MsiGetSourcePathW(h, name.as_ptr(), p, n))
            } else {
                string(|p, n| MsiGetTargetPathW(h, name.as_ptr(), p, n))
            }
        }
        8 => action(MsiDoActionW(h, args.text(0)?.as_ptr())),
        9 => action(MsiSequenceW(
            h,
            args.text(0)?.as_ptr(),
            args.optional_int(1)?,
        )),
        10 => Ok(Output::Number(MsiEvaluateConditionW(
            h,
            args.text(0)?.as_ptr(),
        ))),
        11 => {
            let field = args.handle(0, Kind::Record, false)?;
            string(|p, n| MsiFormatRecordW(h, field, p, n))
        }
        14 if args.put => done(MsiSetFeatureStateW(h, args.text(0)?.as_ptr(), args.int(1)?)),
        18 if args.put => done(MsiSetComponentStateW(
            h,
            args.text(0)?.as_ptr(),
            args.int(1)?,
        )),
        13 | 14 | 17 | 18 => {
            let name = args.text(0)?;
            let (mut current, mut request) = (0, 0);
            if id < 17 {
                ok(MsiGetFeatureStateW(
                    h,
                    name.as_ptr(),
                    &mut current,
                    &mut request,
                ))?;
            } else {
                ok(MsiGetComponentStateW(
                    h,
                    name.as_ptr(),
                    &mut current,
                    &mut request,
                ))?;
            }
            Ok(Output::Number(if id == 13 || id == 17 {
                current
            } else {
                request
            }))
        }
        15 => {
            let mut states = 0;
            ok(MsiGetFeatureValidStatesW(
                h,
                args.text(0)?.as_ptr(),
                &mut states,
            ))?;
            Ok(Output::Number(states as i32))
        }
        16 => {
            let mut cost = 0;
            ok(MsiGetFeatureCostW(
                h,
                args.text(0)?.as_ptr(),
                args.int(1)?,
                args.int(2)?,
                &mut cost,
            ))?;
            Ok(Output::Number(cost))
        }
        19 => done(MsiSetInstallLevel(h, args.int(0)?)),
        20 => match MsiVerifyDiskSpace(h) {
            ERROR_SUCCESS => Ok(Output::Bool(true)),
            112 => Ok(Output::Bool(false)), // ERROR_DISK_FULL
            _ => Err(DISP_E_EXCEPTION),
        },
        _ => Err(DISP_E_MEMBERNOTFOUND),
    }
}

unsafe fn open_summary(db: MSIHANDLE, file: LPCWSTR, count: i32) -> Call<Output> {
    let count = u32::try_from(count).map_err(|_| DISP_E_EXCEPTION)?;
    let mut si = 0;
    ok(MsiGetSummaryInformationW(db, file, count, &mut si))?;
    object(Kind::Summary, si)
}

unsafe fn summary(h: MSIHANDLE, id: i32, args: &Args) -> Call<Output> {
    match id {
        1 if args.put => {
            let pid = args.int(0)? as u32;
            match args.ty(1) {
                VT_I2 | VT_I4 => done(MsiSummaryInfoSetPropertyW(
                    h,
                    pid,
                    args.ty(1) as u32,
                    args.int(1)?,
                    null(),
                    null(),
                )),
                VT_BSTR => done(MsiSummaryInfoSetPropertyW(
                    h,
                    pid,
                    30,
                    0,
                    null(),
                    args.text(1)?.as_ptr(),
                )),
                VT_DATE => {
                    let mut st = SYSTEMTIME::default();
                    let mut local = FILETIME::default();
                    let mut utc = FILETIME::default();
                    if oleaut32::variant_time_to_system_time_impl(
                        args.date(1)?,
                        std::ptr::addr_of_mut!(st).cast(),
                    ) == 0
                        || time::SystemTimeToFileTime(&st, &mut local) == FALSE
                        || time::LocalFileTimeToFileTime(&local, &mut utc) == FALSE
                    {
                        return Err(DISP_E_EXCEPTION);
                    }
                    done(MsiSummaryInfoSetPropertyW(h, pid, 64, 0, &utc, null()))
                }
                _ => Err(args.mismatch(1)),
            }
        }
        1 => {
            let pid = args.int(0)? as u32;
            let (mut ty, mut number) = (0, 0);
            let mut utc = FILETIME::default();
            ok(MsiSummaryInfoGetPropertyW(
                h,
                pid,
                &mut ty,
                &mut number,
                &mut utc,
                null_mut(),
                null_mut(),
            ))?;
            match ty {
                0 => Ok(Output::Void),
                2 | 3 => Ok(Output::Number(number)),
                30 | 31 => string(|p, n| {
                    MsiSummaryInfoGetPropertyW(h, pid, null_mut(), null_mut(), null_mut(), p, n)
                }),
                64 => {
                    let mut st = SYSTEMTIME::default();
                    let mut local = FILETIME::default();
                    let mut date = 0.0;
                    if time::FileTimeToLocalFileTime(&utc, &mut local) == FALSE
                        || time::FileTimeToSystemTime(&local, &mut st) == FALSE
                        || oleaut32::SystemTimeToVariantTime(
                            std::ptr::addr_of!(st).cast(),
                            &mut date,
                        ) == 0
                    {
                        return Err(DISP_E_EXCEPTION);
                    }
                    Ok(Output::Date(date))
                }
                _ => Err(DISP_E_EXCEPTION),
            }
        }
        2 => {
            let mut count = 0;
            ok(MsiSummaryInfoGetPropertyCount(h, &mut count))?;
            Ok(Output::Number(count as i32))
        }
        3 => done(MsiSummaryInfoPersist(h)),
        _ => Err(DISP_E_MEMBERNOTFOUND),
    }
}
