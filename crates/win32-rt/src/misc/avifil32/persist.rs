// File identity and load semantics adapted from Wine 12.0-rc2,
// dlls/avifil32/{avifile,wavfile}.c, Copyright 2002-2003 Michael Günnewig,
// LGPL-2.1-or-later.
//! IPersistFile on the two disk-backed VfW handlers. A regular save commits
//! the descriptor we opened. Save As switches to a new guarded descriptor
//! only after the complete container has been written successfully.
//! <https://learn.microsoft.com/windows/win32/api/objidl/nf-objidl-ipersistfile-save>

use super::*;
use crate::com::register_vtable_once;
use crate::misc::ole32::CoTaskMemAlloc;
use std::sync::OnceLock;

pub(super) const OFFSET: usize = std::mem::size_of::<usize>();
pub(super) const IID_PERSIST_FILE: Guid = guid("0000010b-0000-0000-c000-000000000046");
const IID_PERSIST: Guid = guid("0000010c-0000-0000-c000-000000000046");
const AVIERR_ERROR: HRESULT = 0x8004_40c7u32 as HRESULT;

pub(super) fn supported(this: usize, iid: Guid) -> bool {
    matches!(iid, IID_PERSIST_FILE | IID_PERSIST)
        && (custom_file::get(this).is_some()
            || file_for(this).is_some_and(|file| {
                file.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .backing
                    .is_some()
            }))
}

pub(super) fn vtable() -> usize {
    static TABLE: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            query as *const () as usize,
            retain as *const () as usize,
            release as *const () as usize,
            class_id as *const () as usize,
            is_dirty as *const () as usize,
            load as *const () as usize,
            save as *const () as usize,
            completed as *const () as usize,
            current as *const () as usize,
        ]
    }) as usize
}

unsafe extern "win64" fn query(this: usize, iid: *const Guid, out: *mut usize) -> HRESULT {
    interfaces::query_file(this.wrapping_sub(OFFSET), iid, out)
}

unsafe extern "win64" fn retain(this: usize) -> u32 {
    AVIFileAddRef(this.wrapping_sub(OFFSET))
}

unsafe extern "win64" fn release(this: usize) -> u32 {
    AVIFileRelease(this.wrapping_sub(OFFSET))
}

unsafe extern "win64" fn class_id(this: usize, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return AVIERR_BADPARAM;
    }
    let Some(file) = file_for(this.wrapping_sub(OFFSET)) else {
        return custom_file::persist(this.wrapping_sub(OFFSET), 3, &[out as u64]);
    };
    let state = file.lock().unwrap_or_else(|e| e.into_inner());
    out.write_unaligned(if state.wave() {
        CLSID_WAV_FILE
    } else {
        CLSID_AVI_FILE
    });
    S_OK
}

unsafe extern "win64" fn is_dirty(this: usize) -> HRESULT {
    let Some(file) = file_for(this.wrapping_sub(OFFSET)) else {
        return custom_file::persist(this.wrapping_sub(OFFSET), 4, &[]);
    };
    let state = file.lock().unwrap_or_else(|e| e.into_inner());
    if state.dirty {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn load(this: usize, name: LPCWSTR, mode: u32) -> HRESULT {
    if name.is_null() {
        return AVIERR_BADPARAM;
    }
    // AVIFileOpen has already called Load on every native object published
    // here. VfW rejects a second Load, even for a different destination.
    if file_for(this.wrapping_sub(OFFSET)).is_some() {
        AVIERR_ERROR
    } else {
        custom_file::persist(this.wrapping_sub(OFFSET), 5, &[name as u64, mode as u64])
    }
}

impl AviFileState {
    fn save_file(&mut self, name: Option<String>, remember: bool) -> Result<(), HRESULT> {
        let opened = self.backing.as_ref().ok_or(AVIERR_BADHANDLE)?;
        if opened.saving {
            return Err(AVIERR_READONLY);
        }
        let update = name.is_none() || remember;
        if name.as_ref().is_none_or(|p| p == &opened.name) {
            if !self.writable {
                return Err(AVIERR_READONLY);
            }
            let dirty = self.dirty;
            self.flush_to_disk()?;
            if !update {
                self.dirty = dirty;
            }
        } else if let Some(destination) = name {
            self.ensure_samples()?;
            let bytes = self.encoded()?;
            let mut target = guarded_open(&destination, OF_CREATE | OF_WRITE | 0x10)?;
            write_file(&mut target.file, &bytes)?;
            if update {
                self.backing = Some(target);
                self.writable = true;
                self.dirty = false;
                metadata::refresh_offsets(&bytes, &mut self.chunks);
            }
        }
        if update {
            // IPersistFile::SaveCompleted releases the NoScribble restriction.
            self.backing.as_mut().ok_or(AVIERR_BADHANDLE)?.saving = true;
        }
        Ok(())
    }
}

unsafe extern "win64" fn save(this: usize, name: LPCWSTR, remember: BOOL) -> HRESULT {
    let Some(file) = file_for(this.wrapping_sub(OFFSET)) else {
        return custom_file::persist(
            this.wrapping_sub(OFFSET),
            6,
            &[name as u64, remember as u64],
        );
    };
    let requested = if name.is_null() {
        None
    } else {
        match guest_path(name as usize, true) {
            Ok(name) => Some(name),
            Err(hr) => return hr,
        }
    };
    let mut state = file.lock().unwrap_or_else(|e| e.into_inner());
    state
        .save_file(requested, remember != 0)
        .err()
        .unwrap_or(S_OK)
}

unsafe extern "win64" fn completed(this: usize, name: LPCWSTR) -> HRESULT {
    let Some(file) = file_for(this.wrapping_sub(OFFSET)) else {
        return custom_file::persist(this.wrapping_sub(OFFSET), 7, &[name as u64]);
    };
    let mut state = file.lock().unwrap_or_else(|e| e.into_inner());
    let Some(opened) = state.backing.as_mut() else {
        return AVIERR_BADHANDLE;
    };
    opened.saving = false;
    S_OK
}

unsafe extern "win64" fn current(this: usize, out: *mut *mut u16) -> HRESULT {
    if out.is_null() {
        return AVIERR_BADPARAM;
    }
    out.write_unaligned(std::ptr::null_mut());
    let Some(file) = file_for(this.wrapping_sub(OFFSET)) else {
        return custom_file::persist(this.wrapping_sub(OFFSET), 8, &[out as u64]);
    };
    let name = {
        let state = file.lock().unwrap_or_else(|e| e.into_inner());
        let Some(opened) = state.backing.as_ref() else {
            return AVIERR_BADHANDLE;
        };
        crate::strings::to_wide_z(&opened.name)
    };
    // CoTaskMem can invoke guest IMallocSpy hooks. Never hold the file lock.
    let mem = CoTaskMemAlloc(std::mem::size_of_val(name.as_slice())).cast::<u16>();
    if mem.is_null() {
        return AVIERR_MEMORY;
    }
    std::ptr::copy_nonoverlapping(
        name.as_ptr().cast::<u8>(),
        mem.cast::<u8>(),
        std::mem::size_of_val(name.as_slice()),
    );
    out.write_unaligned(mem);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, IID_IUnknown};
    use crate::misc::ole32::CoTaskMemFree;
    use std::ptr::{null, null_mut};

    unsafe fn check_current(persist: *mut c_void, expected: &[u16]) {
        let mut storage = [0xccu8; 10];
        let out = storage.as_mut_ptr().add(1).cast::<*mut u16>();
        assert_eq!(com_call_slot(persist, 8, out as u64, 0, 0), S_OK);
        let name = out.read_unaligned();
        assert!(!name.is_null());
        for (i, &unit) in expected.iter().enumerate() {
            assert_eq!(name.add(i).read_unaligned(), unit);
        }
        CoTaskMemFree(name.cast());
        assert_eq!((storage[0], storage[9]), (0xcc, 0xcc));
    }

    #[test]
    fn persist_file_shares_identity_and_commits_copies_and_save_as_to_guarded_descriptors() {
        let root = std::env::temp_dir().join(format!("win32_avi_persist_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviPersist", &root);
        let original = crate::strings::to_wide_z(r"V:\AviPersist\base.avi");
        let copy = crate::strings::to_wide_z(r"V:\AviPersist\copy.avi");
        let missing = crate::strings::to_wide_z(r"V:\AviPersist\missing\next.avi");
        let next = crate::strings::to_wide_z(r"V:\AviPersist\next.avi");
        let tag = u32::from_le_bytes(*b"note");
        let chunks = |name: &str| {
            parse_riff_avi(&std::fs::read(root.join(name)).unwrap())
                .unwrap()
                .layout
                .top
        };
        unsafe {
            let mut h = 0;
            assert_eq!(
                AVIFileOpenW(&mut h, original.as_ptr(), OF_CREATE, null()),
                S_OK
            );
            let (mut persist, mut base, mut unknown) = (null_mut(), null_mut(), null_mut());
            assert_eq!(
                com_call_qi(h as *mut c_void, &IID_PERSIST_FILE, &mut persist),
                S_OK
            );
            assert_eq!(com_call_qi(persist, &IID_PERSIST, &mut base), S_OK);
            assert_eq!(base, persist);
            assert_eq!(com_call_release(base), 2);
            assert_eq!(com_call_qi(persist, &IID_IUnknown, &mut unknown), S_OK);
            assert_eq!(unknown as usize, h);
            assert_eq!(com_call_release(unknown), 2);
            let mut cls = [0xaau8; 18];
            let out = cls.as_mut_ptr().add(1).cast::<Guid>();
            assert_eq!(com_call_slot(persist, 3, out as u64, 0, 0), S_OK);
            assert_eq!(out.read_unaligned(), CLSID_AVI_FILE);
            assert_eq!((cls[0], cls[17]), (0xaa, 0xaa));
            assert_eq!(com_call_slot(persist, 3, 0, 0, 0), AVIERR_BADPARAM);
            assert_eq!(com_call_slot(persist, 8, 0, 0, 0), AVIERR_BADPARAM);
            assert_eq!(
                com_call_slot(persist, 5, next.as_ptr() as u64, 0, 0),
                AVIERR_ERROR
            );
            check_current(persist, &original);
            assert_eq!(com_call_slot(persist, 4, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(persist, 6, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(persist, 4, 0, 0, 0), S_FALSE);
            assert_eq!(
                AVIFileWriteData(h, tag, b"abc".as_ptr(), 3),
                AVIERR_READONLY
            );
            assert_eq!(com_call_slot(persist, 6, 0, 0, 0), AVIERR_READONLY);
            assert_eq!(com_call_slot(persist, 7, 0, 0, 0), S_OK);
            assert_eq!(AVIFileWriteData(h, tag, b"abc".as_ptr(), 3), S_OK);
            assert_eq!(com_call_slot(persist, 4, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(persist, 6, copy.as_ptr() as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(persist, 4, 0, 0, 0), S_OK);
            assert_eq!(chunks("copy.avi")[0].payload, b"abc");
            assert!(chunks("base.avi").is_empty());
            assert_eq!(
                com_call_slot(persist, 6, missing.as_ptr() as u64, 1, 0),
                AVIERR_FILEOPEN
            );
            check_current(persist, &original);
            assert_eq!(com_call_slot(persist, 6, next.as_ptr() as u64, 1, 0), S_OK);
            check_current(persist, &next);
            assert_eq!(com_call_slot(persist, 4, 0, 0, 0), S_FALSE);
            assert_eq!(AVIFileEndRecord(h), AVIERR_READONLY);
            assert_eq!(com_call_slot(persist, 7, next.as_ptr() as u64, 0, 0), S_OK);
            assert_eq!(AVIFileWriteData(h, tag, b"xyz".as_ptr(), 3), S_OK);
            assert_eq!(AVIFileRelease(h), 1);
            assert_eq!(com_call_release(persist), 0);
            assert_eq!(chunks("next.avi")[1].payload, b"xyz");
            assert_eq!(chunks("copy.avi").len(), 1);
            assert!(chunks("base.avi").is_empty());
            let wave = open_avi_file(r"V:\AviPersist\empty.wav", OF_CREATE, null()).unwrap();
            assert_eq!(
                com_call_qi(wave as *mut c_void, &IID_PERSIST_FILE, &mut persist),
                S_OK
            );
            assert_eq!(com_call_slot(persist, 3, out as u64, 0, 0), S_OK);
            assert_eq!(out.read_unaligned(), CLSID_WAV_FILE);
            assert_eq!(com_call_release(persist), 1);
            assert_eq!(AVIFileRelease(wave), 0);
        }
        let _ = std::fs::remove_dir_all(root);
    }
}
