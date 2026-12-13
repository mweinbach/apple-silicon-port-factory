//! Point-and-Print profile metadata for the in-process spooler. See WDK
//! winsplp.h, GenerateCopyFilePaths, SpoolerCopyFileEvent, and Installing
//! Queue-Specific Files. The spooler owns copying; these callbacks select
//! the directories and update the local profile associations.

use super::*;
use crate::misc::winspool_drv::state::{spooler, strip_local_server_prefix, PrinterDataValue};
use crate::user32::guest::{text, valid};

const COPY_KEY: &str = r"copyfiles\icm";
const CLIENT: u32 = 1;
const SERVER: u32 = 2;
const ERROR_INVALID_LEVEL: u32 = 124;
const ERROR_INVALID_PRINTER_NAME: u32 = 1801;
const ERROR_INVALID_DATA: u32 = 13;
const SPLCLIENT_INFO_1_SIZE: usize = 40;

pub unsafe extern "win64" fn GenerateCopyFilePaths(
    printer: LPCWSTR,
    directory: LPCWSTR,
    client: *const u8,
    level: u32,
    source: LPWSTR,
    source_size: *mut u32,
    target: LPWSTR,
    target_size: *mut u32,
    flags: u32,
) -> u32 {
    if level != 1 {
        return ERROR_INVALID_LEVEL;
    }
    if !matches!(flags, CLIENT | SERVER)
        || !valid(client as usize, SPLCLIENT_INFO_1_SIZE, false)
        || (client.cast::<u32>().read_unaligned() as usize) < SPLCLIENT_INFO_1_SIZE
        || !valid(source_size as usize, 4, true)
        || !valid(target_size as usize, 4, true)
    {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(queue) = text(printer.cast(), false, 1024).filter(|s| !s.is_empty()) else {
        return ERROR_INVALID_PRINTER_NAME;
    };
    let Some(relative) = text(directory.cast(), false, 32768) else {
        return ERROR_INVALID_PARAMETER;
    };
    if relative.contains(':')
        || relative
            .split(['/', '\\'])
            .any(|s| matches!(s, "" | "." | ".."))
    {
        return ERROR_INVALID_PARAMETER;
    }
    if spooler()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .find_printer(&queue)
        .is_none()
    {
        return ERROR_INVALID_PRINTER_NAME;
    }
    let src_cap = source_size.read_unaligned() as usize;
    let dst_cap = target_size.read_unaligned() as usize;
    if text(source.cast(), false, src_cap.min(32768)).is_none_or(|s| s.is_empty()) {
        return ERROR_INVALID_PARAMETER;
    }
    // PRINT$ is the virtual spool driver directory. The server hands a
    // relative target to the transport, while a client needs a full path.
    let path = if flags == CLIENT {
        DEFAULT_COLOR_DIR_WIN
    } else {
        relative.as_str()
    };
    let out = strings::to_wide_z(path);
    if dst_cap < out.len() || target.is_null() {
        target_size.write_unaligned(out.len() as u32);
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if !valid(target as usize, out.len() * 2, true) {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::copy_nonoverlapping(out.as_ptr().cast::<u8>(), target.cast(), out.len() * 2);
    0
}

fn utf16(data: &str) -> Vec<u8> {
    data.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// Advertise only printer devices present in the virtual spooler. Keep
/// unrelated keys and values on a queue intact.
pub(super) fn publish(queue: &str, profiles: &[String]) {
    let mut spool = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(printer) = spool.find_printer_mut(queue) else {
        return;
    };
    let key = printer.data_keys.entry(COPY_KEY.to_string()).or_default();
    key.retain(|name, _| {
        !matches!(
            name.to_ascii_lowercase().as_str(),
            "files" | "module" | "directory"
        )
    });
    if profiles.is_empty() {
        if key.is_empty() {
            printer.data_keys.remove(COPY_KEY);
        }
        return;
    }
    let mut files = Vec::new();
    for name in profiles {
        files.extend(utf16(basename_str(name)));
    }
    files.extend([0, 0]);
    for (name, ty, data) in [
        ("Directory", 1, utf16("Color")),
        ("Files", 7, files),
        ("Module", 1, utf16("mscms.dll")),
    ] {
        key.insert(name.to_string(), PrinterDataValue { ty, data });
    }
}

/// Decode REG_MULTI_SZ before updating any associations. A download may
/// also include DLLs or other non-profile data, which are not opened here.
fn profiles(value: &PrinterDataValue) -> Result<Vec<String>, u32> {
    if value.ty != 7
        || value.data.len() < 4
        || value.data.len() % 2 != 0
        || !value.data.ends_with(&[0, 0, 0, 0])
    {
        return Err(ERROR_INVALID_DATA);
    }
    let units: Vec<_> = value
        .data
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .collect();
    let mut list = Vec::new();
    let available = collect_candidate_profiles();
    for word in units.split(|w| *w == 0).take_while(|w| !w.is_empty()) {
        let name = String::from_utf16(word).map_err(|_| ERROR_INVALID_DATA)?;
        if name.contains(['/', '\\', ':']) {
            return Err(ERROR_INVALID_DATA);
        }
        if !matches!(
            name.rsplit('.')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str(),
            "icc" | "icm"
        ) {
            continue;
        }
        let Some((canonical, _)) = available.iter().find(|(n, _)| name.eq_ignore_ascii_case(n))
        else {
            return Err(ERROR_FILE_NOT_FOUND);
        };
        if !list.contains(canonical) {
            list.push(canonical.clone());
        }
    }
    Ok(list)
}

fn event(queue: &str, key: &str, event: u32) -> Result<(), u32> {
    if !(1..=5).contains(&event) || queue.is_empty() || key.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // A print processor may multiplex callbacks for several components.
    if !key.eq_ignore_ascii_case("ICM") && !key.eq_ignore_ascii_case(COPY_KEY) {
        return Ok(());
    }
    let device = strip_local_server_prefix(queue).to_ascii_lowercase();
    if matches!(event, 2 | 4) {
        // DELETE_PRINTER / DELETE_PRINTER_CONNECTION can arrive after the
        // spooler has removed all metadata for the queue.
        let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
        g.device_associations.remove(&device);
        return Ok(());
    }
    let value = {
        let spool = spooler().lock().unwrap_or_else(|e| e.into_inner());
        let printer = spool
            .find_printer(queue)
            .ok_or(ERROR_INVALID_PRINTER_NAME)?;
        printer.data_keys.get(COPY_KEY).and_then(|k| {
            k.iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("Files"))
                .map(|(_, value)| value.clone())
        })
    };
    // The Directory and Module entries may arrive before Files.
    if let Some(value) = value {
        let list = profiles(&value)?;
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .device_associations
            .insert(device, list);
    }
    Ok(())
}

pub unsafe extern "win64" fn SpoolerCopyFileEvent(
    printer: LPCWSTR,
    key: LPCWSTR,
    code: u32,
) -> BOOL {
    let result = match (
        text(printer.cast(), false, 1024),
        text(key.cast(), false, 32768),
    ) {
        (Some(queue), Some(component)) => event(&queue, &component, code),
        _ => Err(ERROR_INVALID_PARAMETER),
    };
    match result {
        Ok(()) => TRUE,
        Err(error) => {
            set_last_error(error);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::winspool_drv::state::DEFAULT_PRINTER_NAME;

    #[test]
    fn point_and_print_relative_paths_unaligned_sizes_and_atomic_profile_changes() {
        unsafe {
            let printer = strings::to_wide_z(DEFAULT_PRINTER_NAME);
            let directory = strings::to_wide_z("Color");
            let mut info = [0u8; 40];
            info[0] = 40;
            let mut source = strings::to_wide_z(r"\\server\print$\color");
            let mut source_size = source.len() as u32;
            let mut buffer = [0x55u8; 257];
            let out = buffer.as_mut_ptr().add(1).cast::<u16>();
            let mut size = [0u8; 5];
            let capacity = size.as_mut_ptr().add(1).cast::<u32>();
            let mut call = |level, flags| {
                GenerateCopyFilePaths(
                    printer.as_ptr(),
                    directory.as_ptr(),
                    info.as_ptr(),
                    level,
                    source.as_mut_ptr(),
                    &mut source_size,
                    out,
                    capacity,
                    flags,
                )
            };
            assert_eq!(call(2, CLIENT), ERROR_INVALID_LEVEL);
            assert_eq!(call(1, 0), ERROR_INVALID_PARAMETER);
            assert_eq!(call(1, CLIENT), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(
                capacity.read_unaligned() as usize,
                DEFAULT_COLOR_DIR_WIN.len() + 1
            );
            assert_eq!(buffer, [0x55; 257]);
            assert_eq!(call(1, CLIENT), 0);
            assert_eq!(strings::read_wide_z(out, 128), DEFAULT_COLOR_DIR_WIN);
            assert_eq!(call(1, SERVER), 0);
            assert_eq!(strings::read_wide_z(out, 128), "Color");
            assert_eq!(buffer[0], 0x55);
            assert_eq!(
                strings::read_wide_z(source.as_ptr(), 128),
                r"\\server\print$\color"
            );

            let mut value = PrinterDataValue {
                ty: 7,
                data: utf16(DEFAULT_SRGB_FILENAME),
            };
            assert_eq!(profiles(&value), Err(ERROR_INVALID_DATA));
            value.data.extend([0, 0]);
            assert_eq!(profiles(&value).unwrap(), [DEFAULT_SRGB_FILENAME]);
            let mut bad = utf16("..\\unknown.icm");
            bad.extend(value.data);
            value.data = bad;
            assert_eq!(profiles(&value), Err(ERROR_INVALID_DATA));
            assert_eq!(
                event(DEFAULT_PRINTER_NAME, COPY_KEY, 0),
                Err(ERROR_INVALID_PARAMETER)
            );
            assert_eq!(
                event("not a queue", "ICM", 5),
                Err(ERROR_INVALID_PRINTER_NAME)
            );
        }
    }
}
