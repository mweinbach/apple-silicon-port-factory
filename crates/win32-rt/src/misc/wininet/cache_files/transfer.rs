//! Local end of FTP GetFile/PutFile. Never adopt arbitrary local paths.
//! One process may send back its own unchanged downloads from guest TEMP.
//! Reuse the cache's guest mount, single-link and open descriptor checks.

use super::*;
use std::collections::{hash_map::RandomState, HashMap};
use std::hash::BuildHasher;
use std::sync::{LazyLock, Mutex};

const MAX_TRACKED: usize = 4096;
static HASHER: LazyLock<RandomState> = LazyLock::new(RandomState::new);
static DOWNLOADS: LazyLock<Mutex<HashMap<String, (CacheFile, u64)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn temp() -> String {
    let tmp = crate::process::get_env("TMP")
        .or_else(|| crate::process::get_env("TEMP"))
        .unwrap_or_else(|| r"C:\Windows\Temp".into());
    crate::path::absolute(&tmp)
        .trim_end_matches('\\')
        .to_string()
}

pub(in crate::misc) struct TempFile(String);

impl TempFile {
    pub(in crate::misc) fn new(name: &str) -> Result<Self, u32> {
        if name.is_empty()
            || name.encode_utf16().count() >= MAX_PATH
            || name.contains('/')
            || name.chars().any(char::is_control)
            || name.split('\\').any(|p| matches!(p, "." | ".."))
        {
            return Err(err::ERROR_INVALID_NAME);
        }
        let (parent, leaf) = name.rsplit_once('\\').ok_or(err::ERROR_ACCESS_DENIED)?;
        if !parent.eq_ignore_ascii_case(&temp())
            || !parent
                .get(0..3)
                .is_some_and(|p| p.eq_ignore_ascii_case(r"C:\"))
            || leaf.is_empty()
            || leaf.ends_with(['.', ' '])
            || leaf.contains([':', '*', '?', '"', '|', '<', '>'])
        {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let lower = parent.to_ascii_lowercase();
        let profile = lower
            .strip_prefix("c:\\users\\")
            .and_then(|p| p.strip_suffix("\\appdata\\local\\temp"))
            .is_some_and(|u| !u.is_empty() && !u.contains(['\\', ':']));
        if !profile && lower != r"c:\windows\temp" && lower != r"c:\temp" {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let mapped = file::host_path(parent)?;
        validate_directory(parent, &mapped)?;
        if file::host_path(name)?.parent() != Some(mapped.as_path()) {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        Ok(Self(name.into()))
    }

    pub(in crate::misc) fn check_new(&self, fail_if_exists: bool) -> Result<(), u32> {
        match std::fs::symlink_metadata(file::host_path(&self.0)?) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_error(e)),
            Ok(_) if fail_if_exists => Err(err::ERROR_FILE_EXISTS),
            Ok(_) => Err(err::ERROR_ACCESS_DENIED),
        }
    }

    pub(in crate::misc) fn save(self, data: &[u8]) -> Result<(), u32> {
        // Recheck the mapping after the network operation. CREATE_NEW is
        // essential even if the caller permits replacement.
        Self::new(&self.0)?;
        let len = u32::try_from(data.len()).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        let mut files = DOWNLOADS.lock().map_err(|_| err::ERROR_GEN_FAILURE)?;
        let key = self.0.to_ascii_lowercase();
        if files.len() >= MAX_TRACKED && !files.contains_key(&key) {
            files.retain(|_, (file, _)| file.verify().is_ok());
            if files.len() >= MAX_TRACKED {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
        }
        let wide = strings::to_wide_z(&self.0);
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | 0x4000_0000,
                0,
                null_mut(),
                CREATE_NEW,
                0x80,
                null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(crate::teb::last_error());
        }
        let open = OpenFile(raw as usize);
        let mut target = CacheFile {
            name: self.0.into(),
            stamp: open.stamp()?,
        };
        target.verify_open(&open)?;
        let mut count = 0;
        let ok = unsafe { file::WriteFile(raw, data.as_ptr().cast(), len, &mut count, null_mut()) };
        let error = crate::teb::last_error();
        if !target.record_write(raw, count as u64) {
            return Err(err::ERROR_INVALID_DATA);
        }
        target.verify_open(&open)?;
        drop(open);
        if ok == FALSE || count != len {
            let _ = target.retire();
            return Err(if ok == FALSE { error } else { 29 }); // ERROR_WRITE_FAULT
        }
        files.insert(key, (target, HASHER.hash_one(data)));
        Ok(())
    }

    pub(in crate::misc) fn read(self) -> Result<Vec<u8>, u32> {
        let (file, hash) = DOWNLOADS
            .lock()
            .map_err(|_| err::ERROR_GEN_FAILURE)?
            .get(&self.0.to_ascii_lowercase())
            .cloned()
            .ok_or(err::ERROR_ACCESS_DENIED)?;
        let open = file.open(false)?;
        let mut data = vec![0; file.size() as usize];
        let mut count = data.len() as u32;
        unsafe {
            open.read(0, data.as_mut_ptr(), &mut count)?;
        }
        file.verify_open(&open)?;
        if count as usize != data.len() || HASHER.hash_one(data.as_slice()) != hash {
            return Err(err::ERROR_INVALID_DATA);
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ftp_temp_files_reject_existing_unowned_replaced_and_linked_names() {
        let dir = temp();
        let nonce = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("wininet-ftp-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(&dir, &root);
        let name = format!(r"{dir}\transfer.txt");
        let host = root.join("transfer.txt");
        assert!(TempFile::new(r"C:\Windows\win.ini").is_err());
        assert!(TempFile::new(&format!(r"{dir}\..\transfer.txt")).is_err());
        let target = || TempFile::new(&name).unwrap();
        assert_eq!(target().read(), Err(err::ERROR_ACCESS_DENIED));
        target().check_new(false).unwrap();
        target().save(b"some bytes").unwrap();
        assert_eq!(std::fs::read(&host).unwrap(), b"some bytes");
        assert_eq!(target().read().unwrap(), b"some bytes");
        assert_eq!(target().check_new(true), Err(err::ERROR_FILE_EXISTS));
        assert_eq!(target().check_new(false), Err(err::ERROR_ACCESS_DENIED));
        let alias = root.join("alias.txt");
        std::fs::hard_link(&host, &alias).unwrap();
        assert!(target().read().is_err());
        std::fs::remove_file(&alias).unwrap();
        std::fs::write(&host, b"replacement").unwrap();
        assert!(target().read().is_err());
        std::fs::remove_file(host).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
