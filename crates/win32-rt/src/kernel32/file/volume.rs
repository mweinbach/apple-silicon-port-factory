//! Guest volume enumeration, label and allocation queries. Adapted from Wine
//! 12.0-rc2 dlls/{kernel32,kernelbase}/volume.c, dlls/ntdll/unix/file.c,
//! include/winbase.h and include/winerror.h.
//! Copyright 1993 Erik Bos, 1996, 2004 Alexandre Julliard, 1999 Petr Tomasek,
//! 2000 Andreas Mohr, 2003 Eric Pouech and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

// Use the same virtual volume already exposed by GetFinalPathNameByHandle.
// Multiple DOS drive names can refer to it. Neither physical volume GUIDs
// nor macOS mount paths belong in these results.
pub(super) const ROOT: &str = r"\\?\Volume{00000000-0000-0000-0000-000000000001}\";
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
const ERROR_NOT_A_REPARSE_POINT: u32 = 4390;
const ERROR_INVALID_LABEL: u32 = 1299;

fn validate_root(root: &str) -> Result<(), u32> {
    if root.eq_ignore_ascii_case(ROOT) {
        return Ok(());
    }
    if !root.ends_with('\\') {
        return Err(err::ERROR_INVALID_NAME);
    }
    let root = root.strip_prefix(r"\\?\").unwrap_or(root);
    if let Some(volume) = dos::mount_status(root) {
        // A DefineDosDevice substitution does not become a volume.
        return if volume { Ok(()) } else { Err(err::ERROR_INVALID_PARAMETER) };
    }
    let b = root.as_bytes();
    if b.len() > 3 {
        return Err(ERROR_NOT_A_REPARSE_POINT);
    }
    if b.len() != 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' {
        return Err(err::ERROR_INVALID_NAME);
    }
    if !mounted_drive_letters().contains(&(b[0].to_ascii_uppercase() as char)) {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    Ok(())
}

pub(super) unsafe fn mount_name(mount: Option<String>, out: LPVOID, cap: u32, wide: bool) -> BOOL {
    let Some(mount) = mount.filter(|_| !out.is_null()) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if let Err(e) = validate_root(&mount) {
        set_err(e);
        return FALSE;
    }
    if cap as usize <= ROOT.len() {
        set_err(ERROR_FILENAME_EXCED_RANGE);
        return FALSE;
    }
    if wide {
        write_wide_buf(ROOT, out.cast(), cap as usize);
    } else {
        write_ansi_buf(ROOT, out.cast(), cap as usize);
    }
    TRUE
}

pub unsafe extern "win64" fn GetVolumeNameForVolumeMountPointA(
    mount: LPCSTR,
    out: LPSTR,
    cap: u32,
) -> BOOL {
    mount_name(from_ansi_opt(mount), out.cast(), cap, false)
}

unsafe fn volume_paths(name: &str, out: LPVOID, cap: u32, returned: *mut u32, wide: bool) -> BOOL {
    if !name.eq_ignore_ascii_case(ROOT) {
        let bytes = name.as_bytes();
        let guid = bytes.len() == ROOT.len()
            && bytes[..11].eq_ignore_ascii_case(br"\\?\Volume{")
            && bytes.ends_with(br"}\")
            && bytes[11..47].iter().enumerate().all(|(i, byte)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    *byte == b'-'
                } else {
                    byte.is_ascii_hexdigit()
                }
            });
        set_err(if guid {
            err::ERROR_FILE_NOT_FOUND
        } else {
            err::ERROR_INVALID_NAME
        });
        return FALSE;
    }
    // Include true drive and folder mounts, excluding DOS substitutions.
    // Each path ends in a NUL and the list has one additional terminator.
    let mut paths = String::new();
    for drive in mounted_drive_letters() {
        if dos::mount_status(&format!("{drive}:")) != Some(false) {
            paths.push(drive);
            paths.push_str(":\\\0");
        }
    }
    for folder in dos::folders() {
        paths.push_str(&folder);
        paths.push('\0');
    }
    let units = if wide { paths.encode_utf16().count() } else { paths.len() };
    let need = units as u32 + 1;
    if !returned.is_null() {
        returned.write_unaligned(need);
    }
    if cap < need {
        set_err(err::ERROR_MORE_DATA);
        return FALSE;
    }
    if out.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if wide {
        write_wide_buf(&paths, out.cast(), cap as usize);
    } else {
        write_ansi_buf(&paths, out.cast(), cap as usize);
    }
    TRUE
}

pub unsafe extern "win64" fn GetVolumePathNamesForVolumeNameW(
    name: LPCWSTR,
    out: LPWSTR,
    cap: u32,
    returned: *mut u32,
) -> BOOL {
    volume_paths(&from_wide(name), out.cast(), cap, returned, true)
}

pub unsafe extern "win64" fn GetVolumePathNamesForVolumeNameA(
    name: LPCSTR,
    out: LPSTR,
    cap: u32,
    returned: *mut u32,
) -> BOOL {
    volume_paths(&from_ansi(name), out.cast(), cap, returned, false)
}

// The sole virtual GUID is consumed by FindFirstVolume. A typed handle
// distinguishes an exhausted enumeration from an invalid or closed one.
struct VolumeSearch;

impl KObject for VolumeSearch {
    fn type_name(&self) -> &'static str {
        "FindVolume"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

unsafe fn first_volume(out: LPVOID, cap: u32, wide: bool) -> HANDLE {
    if cap as usize <= ROOT.len() {
        set_err(ERROR_FILENAME_EXCED_RANGE);
        return INVALID_HANDLE_VALUE;
    }
    if out.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return INVALID_HANDLE_VALUE;
    }
    if wide {
        write_wide_buf(ROOT, out.cast(), cap as usize);
    } else {
        write_ansi_buf(ROOT, out.cast(), cap as usize);
    }
    handles::insert(Arc::new(VolumeSearch))
}

pub unsafe extern "win64" fn FindFirstVolumeW(out: LPWSTR, cap: u32) -> HANDLE {
    first_volume(out.cast(), cap, true)
}

pub unsafe extern "win64" fn FindFirstVolumeA(out: LPSTR, cap: u32) -> HANDLE {
    first_volume(out.cast(), cap, false)
}

fn next_volume(h: HANDLE) -> BOOL {
    set_err(if handles::get_as::<VolumeSearch>(h).is_some() {
        err::ERROR_NO_MORE_FILES
    } else {
        err::ERROR_INVALID_HANDLE
    });
    FALSE
}

pub unsafe extern "win64" fn FindNextVolumeW(h: HANDLE, _out: LPWSTR, _cap: u32) -> BOOL {
    next_volume(h)
}

pub unsafe extern "win64" fn FindNextVolumeA(h: HANDLE, _out: LPSTR, _cap: u32) -> BOOL {
    next_volume(h)
}

pub unsafe extern "win64" fn FindVolumeClose(h: HANDLE) -> BOOL {
    if handles::get_as::<VolumeSearch>(h).is_some() && handles::close(h) {
        TRUE
    } else {
        set_err(err::ERROR_INVALID_HANDLE);
        FALSE
    }
}

// The guest label is scoped to this virtual filesystem instance. Never
// change a physical volume's name or write metadata to a host mount.
static LABEL: Mutex<Option<String>> = Mutex::new(None);

pub(super) fn label() -> String {
    LABEL
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(|| "Macintosh HD".to_owned())
}

fn set_label(root: Option<String>, label: String) -> BOOL {
    let root = root.unwrap_or_else(|| volume_root_for(&path::cwd()));
    if let Err(e) = validate_root(&root) {
        set_err(e);
        return FALSE;
    }
    if label.encode_utf16().count() > 32
        || label.chars().any(|c| c < ' ' || r#"\/:*?"<>|"#.contains(c))
    {
        set_err(ERROR_INVALID_LABEL);
        return FALSE;
    }
    *LABEL.lock().unwrap() = Some(label);
    TRUE
}

pub unsafe extern "win64" fn SetVolumeLabelW(root: LPCWSTR, name: LPCWSTR) -> BOOL {
    set_label(from_wide_opt(root), from_wide(name))
}

pub unsafe extern "win64" fn SetVolumeLabelA(root: LPCSTR, name: LPCSTR) -> BOOL {
    set_label(from_ansi_opt(root), from_ansi(name))
}

pub(super) struct Space {
    pub(super) available: u64,
    pub(super) total: u64,
    pub(super) free: u64,
    pub(super) sector_size: u32,
    pub(super) sectors_per_unit: u32,
}

impl Space {
    pub(super) fn clusters(&self, bytes: u64) -> u64 {
        bytes / (u64::from(self.sector_size) * u64::from(self.sectors_per_unit))
    }

    fn information(&self) -> Result<DiskSpaceInformation, u32> {
        let total = self.clusters(self.total);
        let free = self.clusters(self.free);
        let available = self.clusters(self.available);
        let used = total.checked_sub(free).ok_or(err::ERROR_INVALID_DATA)?;
        Ok(DiskSpaceInformation {
            actual_total: total,
            actual_available: free,
            actual_pool_unavailable: 0,
            caller_total: used.checked_add(available).ok_or(err::ERROR_INVALID_DATA)?,
            caller_available: available,
            caller_pool_unavailable: 0,
            used,
            reserved: 0,
            storage_reserve: 0,
            available_committed: 0,
            pool_available: 0,
            sectors_per_unit: self.sectors_per_unit,
            bytes_per_sector: self.sector_size,
        })
    }
}

pub(super) fn query_space(root: Option<String>) -> Result<Space, u32> {
    let root = root.unwrap_or_else(path::cwd);
    if root.is_empty() {
        return Err(err::ERROR_PATH_NOT_FOUND);
    }
    // A GUID is valid for querying the volume but never maps file names
    // into an arbitrary drive. Use the system drive for the volume root.
    let host = host_path(if root.eq_ignore_ascii_case(ROOT) {
        r"C:\"
    } else {
        &root
    })?;
    if !host.is_dir() {
        return Err(err::ERROR_PATH_NOT_FOUND);
    }
    let path = std::ffi::CString::new(host.as_os_str().as_encoded_bytes())
        .map_err(|_| err::ERROR_INVALID_NAME)?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut st) } != 0 {
        return Err(errno_to_win32(last_errno()));
    }
    space_from_stat(&st)
}

/// NT volume queries refer to the open object. The guest path may have
/// moved since it was opened, so never resolve it again.
pub(crate) fn volume_geometry(file: &FileObj) -> Result<(u64, u64, u64, u32, u32), u32> {
    if !matches!(file.kind, FileKind::Disk | FileKind::Dir)
        || file.win_path.is_empty()
        || file.host_path.is_none()
    {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let meta = file.file().metadata().map_err(|e| io_err(&e))?;
    if !(meta.is_file() || meta.is_dir()) {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatvfs(file.fd(), &mut st) } != 0 {
        return Err(errno_to_win32(last_errno()));
    }
    let info = space_from_stat(&st)?.information()?;
    Ok((
        info.actual_total,
        info.caller_available,
        info.actual_available,
        info.sectors_per_unit,
        info.bytes_per_sector,
    ))
}

fn space_from_stat(st: &libc::statvfs) -> Result<Space, u32> {
    let size = st.f_frsize as u64;
    if size == 0 {
        return Err(err::ERROR_INVALID_DATA);
    }
    let bytes = |units: u64| units.checked_mul(size).ok_or(err::ERROR_INVALID_DATA);
    let (sector_size, sectors_per_unit) = if size == 2048 { (2048, 1) } else { (512, 8) };
    Ok(Space {
        available: bytes(st.f_bavail as u64)?,
        total: bytes(st.f_blocks as u64)?,
        free: bytes(st.f_bfree as u64)?,
        sector_size,
        sectors_per_unit,
    })
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DiskSpaceInformation {
    actual_total: u64,
    actual_available: u64,
    actual_pool_unavailable: u64,
    caller_total: u64,
    caller_available: u64,
    caller_pool_unavailable: u64,
    used: u64,
    reserved: u64,
    storage_reserve: u64,
    available_committed: u64,
    pool_available: u64,
    sectors_per_unit: u32,
    bytes_per_sector: u32,
}

const _: () = assert!(std::mem::size_of::<DiskSpaceInformation>() == 96);

unsafe fn disk_information(root: Option<String>, info: LPVOID) -> HRESULT {
    if info.is_null() {
        return 0xd000_000du32 as HRESULT; // HRESULT_FROM_NT(STATUS_INVALID_PARAMETER)
    }
    match query_space(root).and_then(|space| space.information()) {
        Ok(result) => {
            info.cast::<DiskSpaceInformation>().write_unaligned(result);
            S_OK
        }
        Err(error) => {
            set_err(error);
            0x8007_0003u32 as HRESULT // Wine maps a failed open to HRESULT_FROM_WIN32(ERROR_PATH_NOT_FOUND).
        }
    }
}

pub unsafe extern "win64" fn GetDiskSpaceInformationW(root: LPCWSTR, info: LPVOID) -> HRESULT {
    disk_information(from_wide_opt(root), info)
}

pub unsafe extern "win64" fn GetDiskSpaceInformationA(root: LPCSTR, info: LPVOID) -> HRESULT {
    disk_information(from_ansi_opt(root), info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn volume_search_and_drive_names_round_trip_with_odd_buffers() {
        let _mount = path::tests::scoped_mount_for_test(r"Q:\port-volume", &std::env::temp_dir());
        let start: unsafe extern "win64" fn(LPWSTR, u32) -> HANDLE = FindFirstVolumeW;
        assert_eq!(
            crate::lookup("kernel32.dll", "FindFirstVolumeW"),
            Some(start as *const ())
        );
        unsafe {
            let mut volume = [0xcdu8; 102];
            let out = volume.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(start(out, 49), INVALID_HANDLE_VALUE);
            assert_eq!(teb::last_error(), ERROR_FILENAME_EXCED_RANGE);
            assert_eq!(volume, [0xcd; 102]);
            let search = start(out, 50);
            assert_ne!(search, INVALID_HANDLE_VALUE);
            assert_eq!(from_wide(out), ROOT);
            let mut ansi = [0xadu8; 51];
            assert_eq!(
                GetVolumeNameForVolumeMountPointA(b"q:\\\0".as_ptr(), ansi.as_mut_ptr(), 50),
                TRUE
            );
            assert_eq!(from_ansi(ansi.as_ptr()), ROOT);
            assert_eq!(ansi[50], 0xad);
            assert_eq!(
                GetVolumeNameForVolumeMountPointW(to_wide_z("Q:").as_ptr(), out, 50),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_NAME);
            assert_eq!(FindClose(search), FALSE);
            assert_eq!(FindNextVolumeA(search, ansi.as_mut_ptr(), 50), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NO_MORE_FILES);
            assert_eq!(FindVolumeClose(search), TRUE);
            assert_eq!(FindNextVolumeW(search, out, 50), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(FindVolumeClose(search), FALSE);

            let mut bytes = [0xabu8; 6];
            let count = bytes.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                GetVolumePathNamesForVolumeNameW(out, null_mut(), 0, count),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_MORE_DATA);
            let size = count.read_unaligned();
            assert_eq!(size, 4 * mounted_drive_letters().len() as u32 + 1);
            let mut paths = vec![0xadu8; size as usize * 2 + 2];
            let wide = paths.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                GetVolumePathNamesForVolumeNameW(out, wide, size - 1, count),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_MORE_DATA);
            assert!(paths.iter().all(|&b| b == 0xad));
            assert_eq!(
                GetVolumePathNamesForVolumeNameW(out, wide, size, count),
                TRUE
            );
            let mut narrow = vec![0xccu8; size as usize];
            assert_eq!(
                GetVolumePathNamesForVolumeNameA(
                    ansi.as_ptr(),
                    narrow.as_mut_ptr(),
                    size,
                    null_mut()
                ),
                TRUE
            );
            assert!(narrow.windows(4).any(|b| b == b"Q:\\\0"));
            assert_eq!(&narrow[size as usize - 2..], &[0, 0]);
            for (i, &ch) in narrow.iter().enumerate() {
                assert_eq!(wide.add(i).read_unaligned(), u16::from(ch));
            }
            assert_eq!((paths[0], paths[paths.len() - 1]), (0xad, 0xad));
            assert_eq!((bytes[0], bytes[5]), (0xab, 0xab));
            assert_eq!((volume[0], volume[101]), (0xcd, 0xcd));
            let unknown = to_wide_z(&ROOT.replace("001}", "000}"));
            assert_eq!(
                GetVolumePathNamesForVolumeNameW(unknown.as_ptr(), wide, size, count),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(
                GetVolumePathNamesForVolumeNameW(null(), wide, size, count),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_NAME);
        }
    }

    #[test]
    fn pinned_volume_geometry_matches_the_mount_even_after_rename() {
        let root = std::env::temp_dir().join(format!("port-geometry-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\geometry", &root);
        std::fs::write(root.join("first"), b"item").unwrap();
        let h = create_file(r"Q:\geometry\first", GENERIC_READ, OPEN_EXISTING, 0).unwrap();
        let dir = create_file(
            r"Q:\geometry",
            GENERIC_READ,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
        )
        .unwrap();
        let expected = query_space(Some(r"Q:\geometry".into())).unwrap();
        std::fs::rename(root.join("first"), root.join("moved")).unwrap();
        for handle in [h, dir] {
            let (total, available, free, units, bytes) =
                volume_geometry(&get_file(handle).unwrap()).unwrap();
            assert_eq!(total, expected.clusters(expected.total));
            assert_eq!(
                (units, bytes),
                (expected.sectors_per_unit, expected.sector_size)
            );
            assert!(free <= total && available <= total);
            assert!(handles::close(handle));
        }
        let nul = create_file("NUL", GENERIC_READ, OPEN_EXISTING, 0).unwrap();
        assert_eq!(
            volume_geometry(&get_file(nul).unwrap()),
            Err(err::ERROR_INVALID_HANDLE)
        );
        assert!(handles::close(nul));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn disk_information_separates_actual_and_caller_allocations() {
        let space = Space {
            total: 40960,
            free: 16384,
            available: 12288,
            sector_size: 512,
            sectors_per_unit: 8,
        };
        let info = space.information().unwrap();
        assert_eq!(
            (info.actual_total, info.actual_available, info.used),
            (10, 4, 6)
        );
        assert_eq!((info.caller_total, info.caller_available), (9, 3));
        let _mount =
            path::tests::scoped_mount_for_test(r"Q:\port-disk-info", &std::env::temp_dir());
        let root = to_wide_z(r"Q:\port-disk-info");
        let mut buf = [0xabu8; 98];
        unsafe {
            let out = buf.as_mut_ptr().add(1).cast::<c_void>();
            assert_eq!(
                GetDiskSpaceInformationA(null(), null_mut()),
                0xd000_000du32 as HRESULT
            );
            assert_eq!(
                GetDiskSpaceInformationA(b"\0".as_ptr(), out),
                0x8007_0003u32 as HRESULT
            );
            assert_eq!(buf, [0xab; 98]);
            assert_eq!(GetDiskSpaceInformationW(root.as_ptr(), out), S_OK);
            let data = out.cast::<DiskSpaceInformation>().read_unaligned();
            assert_eq!(data.actual_total, data.actual_available + data.used);
            assert_eq!(data.caller_total, data.caller_available + data.used);
            assert!(data.actual_total > 0);
            assert_eq!((buf[0], buf[97]), (0xab, 0xab));
            let mut total = [0xccu8; 10];
            let bytes = total.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(
                GetDiskFreeSpaceExW(root.as_ptr(), null_mut(), bytes, null_mut()),
                TRUE
            );
            assert_eq!(
                bytes.read_unaligned()
                    / (u64::from(data.bytes_per_sector) * u64::from(data.sectors_per_unit)),
                data.actual_total
            );
            assert_eq!((total[0], total[9]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn guest_label_round_trips_and_rejects_invalid_updates() {
        struct Restore(Option<String>);
        impl Drop for Restore {
            fn drop(&mut self) {
                *LABEL.lock().unwrap() = self.0.take();
            }
        }
        let _restore = Restore(LABEL.lock().unwrap().clone());
        let mut output = [0xabu8; 68];
        let root = to_wide_z(r"C:\");
        unsafe {
            let out = output.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                SetVolumeLabelA(b"C:\\\0".as_ptr(), b"Guest Label\0".as_ptr()),
                TRUE
            );
            assert_eq!(
                SetVolumeLabelW(root.as_ptr(), to_wide_z(&"a".repeat(33)).as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_LABEL);
            assert_eq!(
                GetVolumeInformationW(
                    root.as_ptr(),
                    out,
                    33,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    0
                ),
                TRUE
            );
            assert_eq!(from_wide(out), "Guest Label");
            assert_eq!(SetVolumeLabelW(root.as_ptr(), null()), TRUE);
            assert_eq!(
                GetVolumeInformationA(
                    null(),
                    output.as_mut_ptr(),
                    68,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    0
                ),
                TRUE
            );
            assert_eq!(output[0], 0);
            assert_eq!(output[67], 0xab);
        }
    }
}
