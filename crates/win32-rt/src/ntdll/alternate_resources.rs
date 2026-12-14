//! Win64 phnt/ntldr.h: LdrLoadAlternateResourceModule returns a mapped
//! address and optional SIZE_T. This is not the older two-argument API.
//! The loader maps satellites as image resources, never executable DLLs.

use super::{
    ResourceImage, STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER,
    STATUS_NOT_SUPPORTED, STATUS_SUCCESS,
};
use crate::kernel32::{memory, module};
use crate::types::{BOOLEAN, HMODULE, NTSTATUS};
use std::sync::{Arc, Mutex};

const STATUS_MUI_FILE_NOT_FOUND: NTSTATUS = 0xc00b0001u32 as i32;
const STATUS_MUI_INVALID_FILE: NTSTATUS = 0xc00b0002u32 as i32;

type Pin = Arc<dyn Send + Sync>;

struct Satellite {
    owner: usize,
    language: String,
    base: usize,
    size: usize,
    guard: Pin,
}

static IMAGES: Mutex<Vec<Satellite>> = Mutex::new(Vec::new());

// The guest has a borrowed image base, not a FreeLibrary handle. Resource
// readers hold an independent reference across a concurrent unload/flush.
pub(super) fn pin(base: usize) -> Option<(usize, Pin)> {
    let images = IMAGES.lock().unwrap();
    let view = images.iter().find(|v| v.base == base)?;
    Some((view.size, view.guard.clone()))
}

pub(super) fn release(owner: usize) {
    IMAGES.lock().unwrap().retain(|v| v.owner != owner);
}

pub unsafe extern "win64" fn LdrLoadAlternateResourceModule(
    module: HMODULE,
    address: *mut HMODULE,
    size: *mut usize,
    flags: u32,
) -> NTSTATUS {
    if module.is_null() || address.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if flags != 0 {
        return STATUS_NOT_SUPPORTED;
    }
    if !memory::guest_io_accessible(address as usize, size_of::<HMODULE>(), true)
        || (!size.is_null()
            && !memory::guest_io_accessible(size as usize, size_of::<usize>(), true))
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let Some(loader) = crate::try_loader() else {
        return STATUS_INVALID_HANDLE;
    };
    let owner = module as usize;
    let Some(path) = loader
        .module_path(Some(owner))
        .filter(|_| loader.is_module_live(owner))
    else {
        return STATUS_INVALID_HANDLE;
    };
    let Some((language, path)) = module::alternate_path(&path) else {
        return STATUS_MUI_FILE_NOT_FOUND;
    };
    let matches = |v: &&Satellite| v.owner == owner && v.language == language;
    let publish = |v: &Satellite| {
        if !size.is_null() {
            size.write_unaligned(v.size);
        }
        address.write_unaligned(v.base as HMODULE);
        STATUS_SUCCESS
    };
    if let Some(view) = IMAGES.lock().unwrap().iter().find(matches) {
        return publish(view);
    }
    // Loader calls can reenter NTDLL. Never make them under IMAGES.
    let Ok(source) = ResourceImage::open(module) else {
        return STATUS_MUI_INVALID_FILE;
    };
    let flags = module::LOAD_LIBRARY_AS_DATAFILE | module::LOAD_LIBRARY_AS_IMAGE_RESOURCE;
    let Ok(handle) = loader.load_library(&path, flags) else {
        return STATUS_MUI_INVALID_FILE;
    };
    let mapping = loader.datafile_mapping(handle).filter(|_| {
        ResourceImage::open(handle as HMODULE)
            .is_ok_and(|alt| module::matching_satellite(&source, &alt, &language))
    });
    loader.free_library(handle);
    let Some((base, length, guard)) = mapping else {
        return STATUS_MUI_INVALID_FILE;
    };
    // Hold the owner through publication. A final unload will then always
    // see the newly published entry when it sends its loader notification.
    if !loader.add_ref_module(owner, false) {
        return STATUS_INVALID_HANDLE;
    }
    let mut images = IMAGES.lock().unwrap();
    if let Some(view) = images.iter().find(matches) {
        publish(view);
    } else {
        let view = Satellite {
            owner,
            language,
            base,
            size: length,
            guard,
        };
        images.push(view);
        publish(images.last().unwrap());
    }
    drop(images);
    loader.free_library(owner);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn LdrUnloadAlternateResourceModule(module: HMODULE) -> BOOLEAN {
    if module.is_null() {
        return 0;
    }
    release(module as usize);
    1
}

pub unsafe extern "win64" fn LdrFlushAlternateResourceModules() -> BOOLEAN {
    IMAGES.lock().unwrap().clear();
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unloading_one_owner_retires_all_its_languages_but_preserves_active_readers() {
        let bytes = Arc::new([0u8; 128]);
        let base = bytes.as_ptr() as usize;
        let owner = base + 16;
        for language in ["fr-FR", "en-US"] {
            IMAGES.lock().unwrap().push(Satellite {
                owner,
                language: language.into(),
                base,
                size: bytes.len(),
                guard: bytes.clone(),
            });
        }
        let (len, reader) = pin(base).unwrap();
        assert_eq!(len, 128);
        unsafe {
            assert_eq!(LdrUnloadAlternateResourceModule(std::ptr::null_mut()), 0);
            assert_eq!(LdrUnloadAlternateResourceModule((owner + 1) as HMODULE), 1);
            assert!(pin(base).is_some());
            assert_eq!(LdrUnloadAlternateResourceModule(owner as HMODULE), 1);
        }
        assert!(pin(base).is_none());
        assert_eq!(Arc::strong_count(&bytes), 2);
        drop(reader);
        assert_eq!(Arc::strong_count(&bytes), 1);
    }
}
