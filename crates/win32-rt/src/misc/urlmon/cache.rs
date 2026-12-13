// Wine 12.0-rc2 dlls/urlmon/umon.c. Copyright 1999 Ulrich Czekalla,
// 2002 Huw D M Davies and 2005 Jacek Caban for CodeWeavers.
// Adapted for local guest files and WinINet's process-local cache.
// LGPL-2.1-or-later. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::*;
use crate::kernel32::file::{CreateFileW, GetFileSizeEx, WriteFile};
use crate::misc::wininet;
use std::io::Read;
use std::ptr::{null, null_mut};

const NORMAL_CACHE_ENTRY: u32 = 1;
const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;

struct Reservation(String);

impl Drop for Reservation {
    fn drop(&mut self) {
        // Commit atomically consumes the reservation. A failed operation
        // can only retire the exact file originally created by WinINet.
        wininet::cancel_cache_reservation(&self.0);
    }
}

struct Destination(HANDLE);

impl Drop for Destination {
    fn drop(&mut self) {
        crate::handles::close(self.0);
    }
}

unsafe fn copy_to_reservation(
    mut source: std::fs::File,
    reservation: &Reservation,
    url: &str,
    callback: *mut c_void,
) -> Result<(), HRESULT> {
    let length = source
        .metadata()
        .map_err(|_| INET_E_RESOURCE_NOT_FOUND)?
        .len();
    let max_progress = length.min(u32::MAX as u64) as u32;
    let file = CreateFileW(
        strings::to_wide_z(&reservation.0).as_ptr(),
        GENERIC_WRITE,
        0,
        null_mut(),
        OPEN_EXISTING,
        0,
        null_mut(),
    );
    if file == INVALID_HANDLE_VALUE {
        return Err(INET_E_DOWNLOAD_FAILURE);
    }
    let destination = Destination(file);
    let mut size = 0;
    // Keep the reservation pinned across reentrant callbacks. Record the
    // exact descriptor stamp for each write and reject any intervening edit.
    // Declaration order releases the writer before closing the descriptor.
    let mut writer =
        wininet::begin_cache_write(&reservation.0, destination.0).ok_or(INET_E_DOWNLOAD_FAILURE)?;
    let mut notify = |bytes: u64, status| {
        if !writer.record(bytes) {
            return Err(INET_E_DOWNLOAD_FAILURE);
        }
        let hr = notify_bsc_progress(
            callback,
            bytes.min(u32::MAX as u64) as u32,
            max_progress,
            status,
            Some(url),
        );
        if !writer.valid() {
            Err(INET_E_DOWNLOAD_FAILURE)
        } else if hr == E_ABORT {
            Err(hr)
        } else {
            Ok(())
        }
    };
    notify(0, BINDSTATUS_BEGINDOWNLOADDATA)?;
    let mut copied = 0u64;
    let mut buf = [0u8; 8192];
    while copied < length {
        let chunk = (length - copied).min(buf.len() as u64) as usize;
        source
            .read_exact(&mut buf[..chunk])
            .map_err(|_| INET_E_DOWNLOAD_FAILURE)?;
        let mut wrote = 0;
        if WriteFile(
            destination.0,
            buf.as_ptr().cast(),
            chunk as u32,
            &mut wrote,
            null_mut(),
        ) == FALSE
            || wrote as usize != chunk
        {
            return Err(INET_E_DOWNLOAD_FAILURE);
        }
        copied += chunk as u64;
        if copied < length {
            notify(copied, BINDSTATUS_DOWNLOADINGDATA)?;
        }
    }
    if GetFileSizeEx(destination.0, &mut size) == FALSE || size < 0 || size as u64 != length {
        return Err(INET_E_DOWNLOAD_FAILURE);
    }
    notify(copied, BINDSTATUS_ENDDOWNLOADDATA)
}

unsafe fn download(url: &str, callback: *mut c_void) -> Result<String, HRESULT> {
    let parsed = ParsedUri::parse(url, URI_CREATE_ALLOW_IMPLICIT_FILE_SCHEME)
        .map_err(|_| INET_E_INVALID_URL)?;
    let dos = local_file_path(&parsed)?;
    let source = crate::kernel32::file::host_path(&dos).map_err(|_| INET_E_RESOURCE_NOT_FOUND)?;
    if !source.is_file() {
        return Err(INET_E_RESOURCE_NOT_FOUND);
    }
    let source = std::fs::File::open(source).map_err(|_| INET_E_RESOURCE_NOT_FOUND)?;
    let wide = strings::to_wide_z(url);
    let extension = parsed
        .extension
        .as_deref()
        .and_then(|s| s.strip_prefix('.'))
        .map(strings::to_wide_z);
    let ext = extension.as_ref().map_or(null(), |s| s.as_ptr());
    let mut name = [0u16; 260];
    if wininet::CreateUrlCacheEntryW(wide.as_ptr(), 0, ext, name.as_mut_ptr(), 0) == FALSE {
        return Err(E_FAIL);
    }
    let reservation = Reservation(strings::from_wide(name.as_ptr()));
    copy_to_reservation(source, &reservation, url, callback)?;
    // A local file has no HTTP response or HTTP headers.
    if wininet::CommitUrlCacheEntryW(
        wide.as_ptr(),
        name.as_ptr(),
        FILETIME::default(),
        FILETIME::default(),
        NORMAL_CACHE_ENTRY,
        null_mut(),
        0,
        ext,
        null(),
    ) == FALSE
    {
        return Err(E_FAIL);
    }
    Ok(reservation.0.clone())
}

pub unsafe extern "win64" fn URLDownloadToCacheFileW(
    _caller: *mut c_void,
    url: LPCWSTR,
    file_name: LPWSTR,
    length: u32,
    _reserved: u32,
    callback: *mut c_void,
) -> HRESULT {
    if url.is_null() || file_name.is_null() {
        return E_INVALIDARG;
    }
    let file = match download(&strings::from_wide(url), callback) {
        Ok(file) => strings::to_wide_z(&file),
        Err(hr) => return hr,
    };
    if file.len() > length as usize {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(
        file.as_ptr().cast::<u8>(),
        file_name.cast::<u8>(),
        file.len() * 2,
    );
    S_OK
}

pub unsafe extern "win64" fn URLDownloadToCacheFileA(
    _caller: *mut c_void,
    url: LPCSTR,
    file_name: LPSTR,
    length: u32,
    _reserved: u32,
    callback: *mut c_void,
) -> HRESULT {
    if url.is_null() || file_name.is_null() {
        return E_INVALIDARG;
    }
    let file = match download(&strings::from_ansi(url), callback) {
        Ok(file) => file,
        Err(hr) => return hr,
    };
    if file.len() >= length as usize {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(file.as_ptr(), file_name, file.len());
    file_name.add(file.len()).write(0);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::host_path;
    use crate::misc::shell32::SHGetSpecialFolderPathW;
    use crate::path::tests::{scoped_mount_for_test, ScopedMountGuard};

    struct Fixture {
        root: std::path::PathBuf,
        _mount: ScopedMountGuard,
        url: String,
        wide: Vec<u16>,
    }

    impl Fixture {
        fn file_count(&self) -> usize {
            fn count(dir: &std::path::Path) -> usize {
                std::fs::read_dir(dir)
                    .unwrap()
                    .map(|item| {
                        let entry = item.unwrap();
                        if entry.file_type().unwrap().is_dir() {
                            count(&entry.path())
                        } else {
                            1
                        }
                    })
                    .sum()
            }
            count(&self.root)
        }

        fn new(contents: &[u8]) -> Self {
            let mut directory = [0u16; 260];
            let guest = unsafe {
                assert_eq!(
                    SHGetSpecialFolderPathW(null_mut(), directory.as_mut_ptr(), 0x20, FALSE),
                    TRUE
                );
                strings::from_wide(directory.as_ptr())
            };
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root =
                std::env::temp_dir().join(format!("urlmon-cache-{}-{nonce}", std::process::id()));
            std::fs::create_dir(&root).unwrap();
            let mount = scoped_mount_for_test(&guest, &root);
            let source = format!("source {nonce}.txt");
            std::fs::write(root.join(&source), contents).unwrap();
            let url = format!("file:///{}/{source}", guest.replace('\\', "/"));
            let wide = strings::to_wide_z(&url);
            Self {
                root,
                _mount: mount,
                url,
                wide,
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            unsafe {
                wininet::DeleteUrlCacheEntryW(self.wide.as_ptr());
            }
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn local_cache_download_commits_exact_bytes_and_reports_short_buffers() {
        let input = (0u8..=255).cycle().take(17323).collect::<Vec<_>>();
        let fixture = Fixture::new(&input);
        unsafe {
            let mut bytes = [0x72u8; 523];
            let out = bytes.as_mut_ptr().add(1).cast();
            let url = fixture.wide.as_ptr();
            assert_eq!(
                URLDownloadToCacheFileW(null_mut(), url, out, 260, 0, null_mut()),
                S_OK
            );
            assert_eq!((bytes[0], bytes[521]), (0x72, 0x72));
            let guest = strings::from_wide(out);
            assert!(guest.ends_with(".txt"));
            let file = host_path(&guest).unwrap();
            assert!(file.starts_with(&fixture.root));
            assert_eq!(std::fs::read(&file).unwrap(), input);
            let mut info = [0u8; 2048];
            let mut size = info.len() as u32;
            assert_eq!(
                wininet::GetUrlCacheEntryInfoW(url, info.as_mut_ptr(), &mut size),
                TRUE
            );
            assert_eq!(
                info.as_ptr().add(36).cast::<u32>().read_unaligned() as usize,
                input.len()
            );
            bytes.fill(0x72);
            let ansi = format!("{}\0", fixture.url);
            assert_eq!(
                URLDownloadToCacheFileA(
                    null_mut(),
                    ansi.as_ptr(),
                    bytes.as_mut_ptr(),
                    1,
                    0,
                    null_mut()
                ),
                E_OUTOFMEMORY
            );
            assert_eq!(bytes, [0x72; 523]);
            assert_eq!(
                URLDownloadToCacheFileA(
                    null_mut(),
                    ansi.as_ptr(),
                    bytes.as_mut_ptr(),
                    260,
                    0,
                    null_mut()
                ),
                S_OK
            );
            let guest = strings::from_ansi(bytes.as_ptr());
            assert_eq!(std::fs::read(host_path(&guest).unwrap()).unwrap(), input);
            assert_eq!(wininet::DeleteUrlCacheEntryW(url), TRUE);
            assert_eq!(fixture.file_count(), 1);
        }
    }

    unsafe extern "win64" fn abort_copy(
        _this: *mut c_void,
        _current: u32,
        _total: u32,
        status: u32,
        _url: LPCWSTR,
    ) -> HRESULT {
        if status == BINDSTATUS_DOWNLOADINGDATA {
            E_ABORT
        } else {
            S_OK
        }
    }

    #[test]
    fn abort_removes_uncommitted_local_copy_without_overwriting_output() {
        let fixture = Fixture::new(&[0x67; 10419]);
        static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
        unsafe {
            let mut vtbl = register_vtable_once(&VTABLE, || {
                [0, 0, 0, 0, 0, 0, abort_copy as *const () as usize]
            });
            let callback = std::ptr::addr_of_mut!(vtbl).cast();
            let mut out = [0x7890; 260];
            let url = fixture.wide.as_ptr();
            assert_eq!(
                URLDownloadToCacheFileW(null_mut(), url, out.as_mut_ptr(), 260, 0, callback),
                E_ABORT
            );
            assert_eq!(out, [0x7890; 260]);
            assert_eq!(fixture.file_count(), 1);
            assert_eq!(
                URLDownloadToCacheFileW(null_mut(), null(), out.as_mut_ptr(), 260, 0, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                URLDownloadToCacheFileW(null_mut(), url, null_mut(), 0, 0, null_mut()),
                E_INVALIDARG
            );
            let missing = strings::to_wide_z(&format!("{}.missing", fixture.url));
            assert_eq!(
                URLDownloadToCacheFileW(
                    null_mut(),
                    missing.as_ptr(),
                    out.as_mut_ptr(),
                    260,
                    0,
                    null_mut()
                ),
                INET_E_RESOURCE_NOT_FOUND
            );
            assert_eq!(out, [0x7890; 260]);
        }
    }

    #[repr(C)]
    struct Reentry {
        vtable: *const usize,
        file: LPCWSTR,
        committed: BOOL,
        edited: bool,
    }

    unsafe extern "win64" fn edit_copy(
        this: *mut Reentry,
        _current: u32,
        _total: u32,
        status: u32,
        url: LPCWSTR,
    ) -> HRESULT {
        if status == BINDSTATUS_DOWNLOADINGDATA {
            let file = (*this).file;
            (*this).committed = wininet::CommitUrlCacheEntryW(
                url,
                file,
                FILETIME::default(),
                FILETIME::default(),
                NORMAL_CACHE_ENTRY,
                null_mut(),
                0,
                null(),
                null(),
            );
            if let Ok(path) = host_path(&strings::from_wide(file)) {
                (*this).edited = std::fs::write(path, b"intervening edit").is_ok();
            }
        }
        S_OK
    }

    #[test]
    fn copy_progress_cannot_publish_partial_data_or_erase_an_external_edit() {
        let fixture = Fixture::new(&[0x32; 10331]);
        static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
        unsafe {
            let url = fixture.wide.as_ptr();
            let mut file = [0u16; 260];
            let ext = strings::to_wide_z("txt");
            assert_eq!(
                wininet::CreateUrlCacheEntryW(url, 0, ext.as_ptr(), file.as_mut_ptr(), 0),
                TRUE
            );
            let reservation = Reservation(strings::from_wide(file.as_ptr()));
            let mut callback = Reentry {
                vtable: register_vtable_once(&VTABLE, || {
                    [0, 0, 0, 0, 0, 0, edit_copy as *const () as usize]
                }),
                file: file.as_ptr(),
                committed: -1,
                edited: false,
            };
            let source = file_url_to_dos_path(&fixture.url).unwrap();
            let input = std::fs::File::open(host_path(&source).unwrap()).unwrap();
            assert_eq!(
                copy_to_reservation(
                    input,
                    &reservation,
                    &fixture.url,
                    std::ptr::addr_of_mut!(callback).cast()
                ),
                Err(INET_E_DOWNLOAD_FAILURE)
            );
            assert_eq!(callback.committed, FALSE);
            assert!(callback.edited);
            let local = host_path(&reservation.0).unwrap();
            drop(reservation);
            assert_eq!(std::fs::read(local).unwrap(), b"intervening edit");
            let mut info = [0u8; 2048];
            let mut size = info.len() as u32;
            assert_eq!(
                wininet::GetUrlCacheEntryInfoW(url, info.as_mut_ptr(), &mut size),
                FALSE
            );
        }
    }
}
