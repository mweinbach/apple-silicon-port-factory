//! Guest PE resource updates. Queueing semantics adapted from Wine
//! 12.0-rc2 dlls/kernel32/resource.c. Copyright 1993 Robert J. Amstadt,
//! 1995, 2003 Alexandre Julliard, 2006 Mike McCormack.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Staging is applied to a file, never to a loaded executable mapping.
//! Signed and mixed-purpose resource sections are not rewritten.
mod image;
mod tree;

use crate::handles::{self, KObject};
use crate::kernel32::{
    file::staging::{Slot, Stamp},
    guest, memory,
};
use crate::ntdll::ResourceKey;
use crate::thread::defer_lock;
use crate::types::{err, BOOL, HANDLE, LPVOID, TRUE};
use image::{Image, MAX_FILE};
use std::sync::{Arc, Mutex};
use tree::{Key, LIMIT};

struct Pending {
    path: String,
    original: Stamp,
    image: Image,
}

struct Updates(Mutex<Option<Pending>>);
impl KObject for Updates {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn type_name(&self) -> &'static str {
        "ResourceUpdate"
    }
}

unsafe fn begin(file: *const u8, wide: bool, clear: BOOL) -> HANDLE {
    let result = (|| {
        let name = String::from_utf16(&guest::text(file, wide, 32768)?)
            .map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)?;
        if name.is_empty() {
            return Err(err::ERROR_INVALID_NAME);
        }
        let path = crate::path::absolute(&name);
        let destination = Slot::destination(&path)?;
        let original = destination.stamp().ok_or(err::ERROR_FILE_NOT_FOUND)?;
        let bytes = destination.read_all(MAX_FILE)?;
        if bytes.is_empty() {
            return Err(1006);
        } // ERROR_FILE_INVALID
        let image = Image::parse(bytes, clear != 0)?;
        let state = Pending {
            path,
            original,
            image,
        };
        Ok(handles::insert(Arc::new(Updates(Mutex::new(Some(state))))))
    })();
    result.unwrap_or_else(|e| {
        guest::fail(e);
        std::ptr::null_mut()
    })
}

pub unsafe extern "win64" fn BeginUpdateResourceA(file: *const u8, clear: BOOL) -> HANDLE {
    begin(file, false, clear)
}
pub unsafe extern "win64" fn BeginUpdateResourceW(file: *const u16, clear: BOOL) -> HANDLE {
    begin(file.cast(), true, clear)
}

fn key(raw: *const u8, wide: bool) -> Result<Key, u32> {
    Ok(match super::resources::parse_key(raw as usize, wide)? {
        ResourceKey::Id(id) => Key::Id(id),
        ResourceKey::Name(text) => Key::Text(text),
    })
}

unsafe fn update(
    handle: HANDLE,
    kind: *const u8,
    name: *const u8,
    lang: u16,
    data: LPVOID,
    len: u32,
    wide: bool,
) -> Result<(), u32> {
    let updates = handles::get_as::<Updates>(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    let kind = key(kind, wide)?;
    let name = key(name, wide)?;
    let length = len as usize;
    if length > LIMIT {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    let payload = if data.is_null() {
        if length != 0 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        None
    } else {
        if length != 0 && !memory::guest_io_accessible(data as usize, length, false) {
            return Err(err::ERROR_NOACCESS);
        }
        let mut bytes = vec![0; length];
        memory::read_guest_io_bytes(data.cast(), &mut bytes).map_err(|_| err::ERROR_NOACCESS)?;
        Some(bytes)
    };
    let mut lock = defer_lock(&updates.0);
    let state = lock.as_mut().ok_or(err::ERROR_INVALID_HANDLE)?;
    let tree = &mut state.image.tree;
    let (kind, name) = tree.matching_keys(kind, name, crate::ntdll::upcase_unit);
    tree.edit(kind, name, lang, payload)?;
    state.image.changed = true;
    Ok(())
}

fn status(result: Result<(), u32>) -> BOOL {
    match result {
        Ok(()) => TRUE,
        Err(error) => guest::fail(error),
    }
}
pub unsafe extern "win64" fn UpdateResourceW(
    handle: HANDLE,
    kind: *const u16,
    name: *const u16,
    lang: u16,
    data: LPVOID,
    len: u32,
) -> BOOL {
    status(update(
        handle,
        kind.cast(),
        name.cast(),
        lang,
        data,
        len,
        true,
    ))
}

pub unsafe extern "win64" fn UpdateResourceA(
    handle: HANDLE,
    kind: *const u8,
    name: *const u8,
    lang: u16,
    data: LPVOID,
    len: u32,
) -> BOOL {
    status(update(handle, kind, name, lang, data, len, false))
}

fn finish(handle: HANDLE, discard: BOOL) -> Result<(), u32> {
    let updates = handles::get_as::<Updates>(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    if !handles::close(handle) {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let pending = defer_lock(&updates.0)
        .take()
        .ok_or(err::ERROR_INVALID_HANDLE)?;
    if discard != 0 || !pending.image.changed {
        return Ok(());
    }
    let bytes = pending.image.finish()?;
    // Begin does not keep the guest file open. Refuse to overwrite a file
    // modified, moved, or remounted since that snapshot was captured.
    let destination = Slot::destination(&pending.path)?;
    if destination.stamp() != Some(pending.original) {
        return Err(err::ERROR_SHARING_VIOLATION);
    }
    let temp = destination.temporary("res")?;
    temp.write_all(&bytes)?;
    destination.install(temp)
}

pub unsafe extern "win64" fn EndUpdateResourceW(handle: HANDLE, discard: BOOL) -> BOOL {
    status(finish(handle, discard))
}
pub unsafe extern "win64" fn EndUpdateResourceA(handle: HANDLE, discard: BOOL) -> BOOL {
    status(finish(handle, discard))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::types::{FALSE, INVALID_HANDLE_VALUE};
    use std::ptr::null_mut;

    struct Root(std::path::PathBuf);
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn discard_commit_readback_and_rename_guard() {
        let root = std::env::temp_dir().join(format!(
            "res-update-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let root = Root(root);

        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\res-update", &root.0);
        let name = r"Q:\res-update\sample.dat";
        let wide = to_wide_z(name);
        let narrow = format!("{name}\0");
        let path = root.0.join("sample.dat");
        let bytes = image::sample(true);
        std::fs::write(&path, &bytes).unwrap();
        let mut content = [0u8; 93];
        let record = &mut content[1..];
        image::put16(record, 0, 92);
        image::put16(record, 2, 52);
        for (i, unit) in "VS_VERSION_INFO\0".encode_utf16().enumerate() {
            image::put16(record, 6 + 2 * i, unit);
        }
        image::put32(record, 40, 0xfeef04bd);
        image::put32(record, 48, 3);
        unsafe {
            let handle = BeginUpdateResourceW(wide.as_ptr(), FALSE);
            assert!(!handle.is_null() && handle != INVALID_HANDLE_VALUE);
            assert_eq!(
                UpdateResourceA(handle, 16 as *const u8, 1 as *const u8, 0, null_mut(), 1),
                FALSE
            );
            assert_eq!(
                UpdateResourceA(
                    handle,
                    16 as *const u8,
                    1 as *const u8,
                    0,
                    record.as_mut_ptr().cast(),
                    92
                ),
                TRUE
            );
            assert_eq!(EndUpdateResourceA(handle, TRUE), TRUE);
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            assert_eq!(EndUpdateResourceW(handle, FALSE), FALSE);
            let handle = BeginUpdateResourceA(narrow.as_ptr(), TRUE);
            assert!(!handle.is_null());
            assert_eq!(
                UpdateResourceW(
                    handle,
                    16 as *const u16,
                    to_wide_z("#1").as_ptr(),
                    0,
                    record.as_mut_ptr().cast(),
                    92
                ),
                TRUE
            );
            // Edits must own their payload rather than the caller's buffer.
            record[48] = 5;
            assert_eq!(EndUpdateResourceW(handle, FALSE), TRUE);
            let blob = crate::misc::version::load_version_blob(name).unwrap();
            assert_eq!(blob[48], 3);
            assert_eq!(&std::fs::read(&path).unwrap()[512..1024], &bytes[512..]);

            let replacement = root.0.join("incoming.dat");
            std::fs::write(&replacement, b"incoming").unwrap();
            let mut output = [0u8; 48];
            let mut n = 1;
            let apply = |flags, output: *mut u8, n: *mut u32| {
                crate::misc::version::VerInstallFileA(
                    flags,
                    b"incoming.dat\0".as_ptr(),
                    b"sample.dat\0".as_ptr(),
                    b"Q:\\res-update\0".as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    output,
                    n,
                )
            };
            assert_eq!(apply(0, output.as_mut_ptr(), &mut n), 0x40006);
            assert!(n > 1 && n <= 48);
            assert_eq!(std::fs::read_dir(&root.0).unwrap().count(), 2);
            n = 48;
            assert_eq!(apply(0, output.as_mut_ptr(), &mut n), 7);
            assert!(output.starts_with(b"ver"));
            assert_eq!(std::fs::read_dir(&root.0).unwrap().count(), 3);
            assert_eq!(apply(1, output.as_mut_ptr(), &mut n), 0);
            assert_eq!(std::fs::read(&path).unwrap(), b"incoming");
            std::fs::write(&path, &bytes).unwrap();
            let stale = BeginUpdateResourceW(wide.as_ptr(), TRUE);
            assert!(!stale.is_null());
            assert_eq!(
                UpdateResourceA(
                    stale,
                    b"test\0".as_ptr(),
                    42 as *const u8,
                    0,
                    record.as_mut_ptr().cast(),
                    92
                ),
                TRUE
            );
            std::fs::rename(&replacement, &path).unwrap();
            assert_eq!(EndUpdateResourceA(stale, FALSE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_SHARING_VIOLATION);
            assert_eq!(std::fs::read(&path).unwrap(), b"incoming");
        }
    }
}
