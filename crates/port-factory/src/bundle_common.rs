//! Shared macOS and iOS bundle staging, signing, shader-cache, Mach-O inspection,
//! and temporary-directory helpers used across `steam_library`, `ios_bundle`,
//! `launcher`, and the `port-factory` CLI.

use anyhow::{bail, Context, Result};
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

// Standalone shader kits have neither a checkout nor an SDK inventory.
const LICENSES: [(&str, &[u8]); 4] = [
    ("LICENSE-LGPL-2.1", include_bytes!("../../../LICENSE-LGPL-2.1")),
    ("LICENSE-MIT", include_bytes!("../../../LICENSE-MIT")),
    ("LICENSE-APACHE", include_bytes!("../../../LICENSE-APACHE")),
    ("THIRD_PARTY_NOTICES.md", include_bytes!("../../../THIRD_PARTY_NOTICES.md")),
];

pub(crate) fn stage_licenses(root: &Path, resources: &Path) -> Result<()> {
    let dir = resources.join("Licenses");
    fs::create_dir_all(&dir)?;
    for (name, embedded) in LICENSES {
        let dest = dir.join(name);
        if crate::runtime_sdk::is_sdk(root) {
            let src = crate::runtime_sdk::artifact(root, &format!("licenses/{name}"), None)?;
            fs::copy(src, dest)?;
        } else if root.join(name).is_file() {
            fs::copy(root.join(name), dest)?;
        } else {
            fs::write(dest, embedded)?;
        }
    }
    verify_licenses(resources)
}

pub(crate) fn verify_licenses(resources: &Path) -> Result<()> {
    let dir = resources.join("Licenses");
    for (name, _) in LICENSES {
        anyhow::ensure!(
            !dir.is_symlink() && dir.join(name).symlink_metadata().is_ok_and(|m| m.is_file() && m.len() > 0),
            "missing or invalid Licenses/{name}"
        );
    }
    Ok(())
}

/// Clone regular payload files on APFS. Existing destinations retain copy semantics.
pub(crate) fn clone_or_copy(src: &Path, dst: &Path) -> std::io::Result<u64> {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        let from = CString::new(src.as_os_str().as_encoded_bytes())?;
        let to = CString::new(dst.as_os_str().as_encoded_bytes())?;
        if unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), 0) } == 0 {
            return Ok(fs::metadata(dst)?.len());
        }
        let err = std::io::Error::last_os_error();
        if !matches!(err.raw_os_error(), Some(libc::EXDEV | libc::ENOTSUP | libc::EEXIST | libc::ENOSYS)) {
            return Err(err);
        }
    }
    fs::copy(src, dst)
}

/// RAII guard that recursively removes a temporary directory when dropped.
#[derive(Debug)]
pub struct TempDirGuard(PathBuf);

impl TempDirGuard {
    /// Wrap an existing directory path so it is deleted on drop.
    pub fn new(path: PathBuf) -> Self {
        Self(path)
    }

    /// Stage a signed product on the destination volume for a final rename.
    pub(crate) fn beside(output: &Path) -> Result<Self> {
        let absolute = std::path::absolute(output)?;
        let parent = absolute.parent().context("missing output parent")?;
        fs::create_dir_all(parent)?;
        let dir = parent.join(format!(
            ".port-stage-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        fs::create_dir(&dir)?;
        Ok(Self::new(dir))
    }

    /// Create a fresh unique directory under `std::env::temp_dir()` with `prefix`.
    pub fn create_unique(prefix: &str) -> Result<Self> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)
            .with_context(|| format!("creating temp directory {}", dir.display()))?;
        Ok(Self(dir))
    }

    /// Create a fresh private (`0o700` on Unix, exclusive) directory under `std::env::temp_dir()`.
    pub(crate) fn create_private(prefix: &str) -> Result<Self> {
        Self::create_private_in(&std::env::temp_dir(), prefix)
    }

    /// Create a fresh private (`0o700` on Unix, exclusive) directory directly inside `parent`.
    pub(crate) fn create_private_in(parent: &Path, prefix: &str) -> Result<Self> {
        #[cfg(unix)]
        {
            use std::ffi::CString;
            use std::os::unix::ffi::{OsStrExt, OsStringExt};
            let template = parent.join(format!("{prefix}.XXXXXX"));
            let mut buf = CString::new(template.as_os_str().as_bytes())
                .context("temp directory template contains NUL byte")?
                .into_bytes_with_nul();
            let ptr = unsafe { libc::mkdtemp(buf.as_mut_ptr().cast::<libc::c_char>()) };
            if ptr.is_null() {
                return Err(std::io::Error::last_os_error()).with_context(|| {
                    format!("creating private temp directory in {}", parent.display())
                });
            }
            buf.pop();
            Ok(Self::new(PathBuf::from(OsString::from_vec(buf))))
        }
        #[cfg(not(unix))]
        {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            for _ in 0..64 {
                let seq = SEQ.fetch_add(1, Ordering::Relaxed);
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos());
                let dir = parent.join(format!("{prefix}-{}-{nanos}-{seq}", std::process::id()));
                match fs::create_dir(&dir) {
                    Ok(()) => return Ok(Self::new(dir)),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => {
                        return Err(e).with_context(|| {
                            format!("creating private temp directory in {}", parent.display())
                        });
                    }
                }
            }
            bail!("exhausted retries creating temp directory in {}", parent.display());
        }
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// On replacement the old product lands in the staging guard's directory.
/// Never unlink the last good product, even on volumes without swap support.
pub(crate) fn publish_app(staged: &Path, output: &Path) -> Result<()> {
    if !output.try_exists()? {
        return Ok(fs::rename(staged, output)?);
    }
    anyhow::ensure!(
        output.is_dir() && !output.is_symlink() && output.extension().is_some_and(|s| s == "app"),
        "expected a regular .app destination"
    );
    publish_directory(staged, output)
}

pub(crate) fn publish_directory(staged: &Path, output: &Path) -> Result<()> {
    if !output.try_exists()? {
        return Ok(fs::rename(staged, output)?);
    }
    #[cfg(target_os = "macos")]
    {
        use std::ffi::{c_char, CString};
        unsafe extern "C" {
            fn renamex_np(from: *const c_char, to: *const c_char, flags: u32) -> i32;
        }
        const RENAME_SWAP: u32 = 2;
        let from = CString::new(staged.as_os_str().as_encoded_bytes())?;
        let to = CString::new(output.as_os_str().as_encoded_bytes())?;
        if unsafe { renamex_np(from.as_ptr(), to.as_ptr(), RENAME_SWAP) } != 0 {
            return Err(std::io::Error::last_os_error())
                .context("atomically replacing existing app");
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    bail!("atomic app replacement requires macOS")
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Exclusive private temporary file (`0o600` on Unix) that is unlinked on drop unless persisted.
pub(crate) struct TempFileGuard {
    file: Option<fs::File>,
    path: PathBuf,
    persisted: bool,
}

impl TempFileGuard {
    pub(crate) fn create_in(parent: &Path, prefix: &str) -> Result<Self> {
        #[cfg(unix)]
        {
            use std::ffi::CString;
            use std::os::unix::ffi::{OsStrExt, OsStringExt};
            use std::os::unix::io::FromRawFd;
            let template = parent.join(format!("{prefix}.XXXXXX"));
            let mut buf = CString::new(template.as_os_str().as_bytes())
                .context("temp file template contains NUL byte")?
                .into_bytes_with_nul();
            let fd = unsafe { libc::mkstemp(buf.as_mut_ptr().cast::<libc::c_char>()) };
            if fd < 0 {
                return Err(std::io::Error::last_os_error())
                    .with_context(|| format!("creating temp file in {}", parent.display()));
            }
            let file = unsafe { fs::File::from_raw_fd(fd) };
            buf.pop();
            Ok(Self {
                file: Some(file),
                path: PathBuf::from(OsString::from_vec(buf)),
                persisted: false,
            })
        }
        #[cfg(not(unix))]
        {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            for _ in 0..64 {
                let seq = SEQ.fetch_add(1, Ordering::Relaxed);
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos());
                let path = parent.join(format!("{prefix}-{}-{nanos}-{seq}", std::process::id()));
                match fs::File::create_new(&path) {
                    Ok(file) => {
                        return Ok(Self {
                            file: Some(file),
                            path,
                            persisted: false,
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => {
                        return Err(e)
                            .with_context(|| format!("creating temp file in {}", parent.display()));
                    }
                }
            }
            bail!("exhausted retries creating temp file in {}", parent.display());
        }
    }

    pub(crate) fn file(&self) -> &fs::File {
        self.file.as_ref().expect("temp file still open")
    }

    pub(crate) fn file_mut(&mut self) -> &mut fs::File {
        self.file.as_mut().expect("temp file still open")
    }

    pub(crate) fn persist(mut self, dest: impl AsRef<Path>) -> Result<()> {
        let dest = dest.as_ref();
        drop(self.file.take());
        fs::rename(&self.path, dest).with_context(|| {
            format!("renaming {} -> {}", self.path.display(), dest.display())
        })?;
        self.persisted = true;
        Ok(())
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.persisted {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Extract the `<string>...</string>` value immediately following `<key>{key}</key>` in an XML plist.
pub fn extract_plist_string(plist_xml: &str, key: &str) -> Option<String> {
    let needle = format!("<key>{key}</key>");
    let pos = plist_xml.find(&needle)?;
    let rest = &plist_xml[pos + needle.len()..];
    let s_start = rest.find("<string>")?;
    let after = &rest[s_start + "<string>".len()..];
    let s_end = after.find("</string>")?;
    Some(after[..s_end].trim().to_string())
}

/// Set `0o755` permissions on a staged executable or dynamic library (Unix only).
pub fn set_executable_mode(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::metadata(path)
            .with_context(|| format!("reading metadata for {}", path.display()))?;
        let mut perms = meta.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms)
            .with_context(|| format!("setting 0755 permissions on {}", path.display()))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Returns `true` when the filesystem containing `path` natively supports extended attributes
/// (`VOL_CAP_INT_EXTENDED_ATTR`, e.g. APFS / HFS+), or `false` when macOS stores extended
/// attributes in AppleDouble (`._*`) sidecar files (e.g. ExFAT / FAT32 external SSDs).
///
/// Fails closed (`true`) if the volume capability cannot be queried so native-xattr volumes
/// never silently ignore `._*` files.
pub fn volume_supports_native_xattrs(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::{c_char, c_int, c_uint, c_void, CString};
        use std::os::unix::ffi::OsStrExt;

        #[repr(C)]
        struct AttrList {
            bitmapcount: u16,
            reserved: u16,
            commonattr: u32,
            volattr: u32,
            dirattr: u32,
            fileattr: u32,
            forkattr: u32,
        }

        #[repr(C)]
        struct VolCapabilitiesAttrBuf {
            length: u32,
            capabilities: [u32; 4],
            valid: [u32; 4],
        }

        extern "C" {
            fn getattrlist(
                path: *const c_char,
                attr_list: *mut c_void,
                attr_buf: *mut c_void,
                attr_buf_size: usize,
                options: c_uint,
            ) -> c_int;
        }

        const ATTR_BIT_MAP_COUNT: u16 = 5;
        const ATTR_VOL_INFO: u32 = 0x8000_0000;
        const ATTR_VOL_CAPABILITIES: u32 = 0x0002_0000;
        const VOL_CAPABILITIES_INTERFACES: usize = 1;
        const VOL_CAP_INT_EXTENDED_ATTR: u32 = 0x0000_4000;

        let mut probe = Some(path);
        while let Some(cur) = probe {
            if cur.exists() {
                let Ok(c_path) = CString::new(cur.as_os_str().as_bytes()) else {
                    return true;
                };
                let mut alist = AttrList {
                    bitmapcount: ATTR_BIT_MAP_COUNT,
                    reserved: 0,
                    commonattr: 0,
                    volattr: ATTR_VOL_INFO | ATTR_VOL_CAPABILITIES,
                    dirattr: 0,
                    fileattr: 0,
                    forkattr: 0,
                };
                let mut buf = VolCapabilitiesAttrBuf {
                    length: 0,
                    capabilities: [0; 4],
                    valid: [0; 4],
                };
                let rc = unsafe {
                    getattrlist(
                        c_path.as_ptr(),
                        (&mut alist as *mut AttrList).cast(),
                        (&mut buf as *mut VolCapabilitiesAttrBuf).cast(),
                        std::mem::size_of::<VolCapabilitiesAttrBuf>(),
                        0,
                    )
                };
                if rc == 0
                    && (buf.length as usize) >= std::mem::size_of::<VolCapabilitiesAttrBuf>()
                    && (buf.valid[VOL_CAPABILITIES_INTERFACES] & VOL_CAP_INT_EXTENDED_ATTR) != 0
                {
                    return (buf.capabilities[VOL_CAPABILITIES_INTERFACES]
                        & VOL_CAP_INT_EXTENDED_ATTR)
                        != 0;
                }
                return true;
            }
            probe = cur.parent();
        }
        true
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        true
    }
}

/// If `file_name` is a macOS AppleDouble sidecar name (`._<sibling>`), returns `<sibling>`.
///
/// Rejects empty siblings, `.` / `..`, nested `._._*` names (XNU forbids AppleDouble files for
/// AppleDouble files), and any name containing path separators or NUL bytes.
pub fn appledouble_sibling_name(file_name: &OsStr) -> Option<OsString> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let rest = file_name.as_bytes().strip_prefix(b"._")?;
        if rest.is_empty()
            || rest == b"."
            || rest == b".."
            || rest.starts_with(b"._")
            || rest.iter().any(|&b| b == b'/' || b == b'\\' || b == 0)
        {
            return None;
        }
        Some(OsString::from_vec(rest.to_vec()))
    }
    #[cfg(not(unix))]
    {
        let rest = file_name.to_str()?.strip_prefix("._")?;
        if rest.is_empty()
            || rest == "."
            || rest == ".."
            || rest.starts_with("._")
            || rest.contains(['/', '\\', '\0'])
        {
            return None;
        }
        Some(OsString::from(rest))
    }
}

/// Validate the header and embedded XNU extended-attribute table of a macOS AppleDouble v2
/// sidecar file (`._*`), matching Apple's `bsd/vfs/vfs_xattr.c` format (`ADH_MAGIC` +
/// `ADH_VERSION` + `"Mac OS X        "` + 2 non-overlapping entries for `AD_FINDERINFO` (9) and
/// `AD_RESOURCE` (2) covering the exact file length + embedded `"ATTR"` header + every
/// `attr_entry_t` record, UTF-8 NUL-terminated unique name, and non-overlapping data range).
pub fn is_valid_macos_appledouble_header(bytes: &[u8], file_size: u64) -> bool {
    const ADH_HEADER_SIZE: u64 = 50; // 26-byte header + 2 * 12-byte entry descriptors
    const AD_FINDERINFO: u32 = 9;
    const AD_RESOURCE: u32 = 2;
    const ATTR_HDR_SIZE: u64 = 36;
    const ATTR_ENTRY_HDR_SIZE: u64 = 11; // offset(4) + length(4) + flags(2) + namelen(1)
    const ATTR_MAX_HDR_SIZE: u64 = 65_536; // XNU `ATTR_MAX_HDR_SIZE`
    const ATTR_MAX_NUM_ATTRS: u16 = 256; // XNU `check_and_swap_attrhdr` limit
    const XATTR_MAX_NAME_WITH_NUL: usize = 128; // XNU `XATTR_MAXNAMELEN` (127) + NUL

    if bytes.len() < ADH_HEADER_SIZE as usize || file_size < ADH_HEADER_SIZE {
        return false;
    }
    if &bytes[0..4] != &[0x00, 0x05, 0x16, 0x07]
        || &bytes[4..8] != &[0x00, 0x02, 0x00, 0x00]
        || &bytes[8..24] != b"Mac OS X        "
    {
        return false;
    }
    let num_entries = u16::from_be_bytes([bytes[24], bytes[25]]);
    if num_entries != 2 {
        return false;
    }

    let read_be_u16 = |off: usize| -> Option<u16> {
        let slice: [u8; 2] = bytes.get(off..off + 2)?.try_into().ok()?;
        Some(u16::from_be_bytes(slice))
    };
    let read_be_u32 = |off: usize| -> Option<u32> {
        let slice: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
        Some(u32::from_be_bytes(slice))
    };

    // XNU `get_xattrinfo` requires `entries[0]` to be `AD_FINDERINFO` starting immediately at
    // `offsetof(apple_double_header_t, finfo)` (50) and `entries[1]` to be `AD_RESOURCE`
    // contiguous through the exact end of file (no gaps or trailing payload smuggling).
    let (Some(e0_id), Some(e0_off), Some(e0_len), Some(e1_id), Some(e1_off), Some(e1_len)) = (
        read_be_u32(26),
        read_be_u32(30),
        read_be_u32(34),
        read_be_u32(38),
        read_be_u32(42),
        read_be_u32(46),
    ) else {
        return false;
    };
    if e0_id != AD_FINDERINFO || e1_id != AD_RESOURCE {
        return false;
    }
    let finder_off = e0_off as u64;
    let finder_len = e0_len as u64;
    let rsrc_off = e1_off as u64;
    let rsrc_len = e1_len as u64;
    if finder_off != ADH_HEADER_SIZE || finder_len <= 32 {
        return false;
    }
    let (Some(finder_end), Some(rsrc_end)) = (
        finder_off.checked_add(finder_len),
        rsrc_off.checked_add(rsrc_len),
    ) else {
        return false;
    };
    if rsrc_off != finder_end || rsrc_end != file_size {
        return false;
    }

    // XNU places `attr_header_t` (36 bytes, magic `"ATTR"`) at 4-byte-aligned `finder_off + 32`.
    let Some(attr_off) = finder_off.checked_add(35).map(|v| v & !3) else {
        return false;
    };
    let Some(attr_hdr_end) = attr_off.checked_add(ATTR_HDR_SIZE) else {
        return false;
    };
    if attr_hdr_end > finder_end || attr_hdr_end > bytes.len() as u64 {
        return false;
    }
    let ao = attr_off as usize;
    if bytes.get(ao..ao + 4) != Some(b"ATTR".as_slice()) {
        return false;
    }
    let (Some(attr_total_size), Some(attr_data_start), Some(attr_data_len), Some(num_attrs)) = (
        read_be_u32(ao + 8),
        read_be_u32(ao + 12),
        read_be_u32(ao + 16),
        read_be_u16(ao + 34),
    ) else {
        return false;
    };
    let attr_total_size = attr_total_size as u64;
    let attr_data_start = attr_data_start as u64;
    let attr_data_len = attr_data_len as u64;
    if attr_total_size < attr_hdr_end || attr_total_size > finder_end {
        return false;
    }
    if attr_data_start < attr_hdr_end
        || attr_data_start > attr_total_size
        || attr_data_start > ATTR_MAX_HDR_SIZE
        || attr_data_start > bytes.len() as u64
    {
        return false;
    }
    let Some(attr_data_end) = attr_data_start.checked_add(attr_data_len) else {
        return false;
    };
    if attr_data_end > attr_total_size || num_attrs > ATTR_MAX_NUM_ATTRS {
        return false;
    }
    if num_attrs == 0 {
        return attr_data_len == 0;
    }

    // Validate every `attr_entry_t` in `attr_hdr_end..attr_data_start` per XNU `vfs_xattr.c`.
    let mut pos = attr_hdr_end;
    let mut total_attr_data_len: u64 = 0;
    let mut seen_names: HashSet<&[u8]> = HashSet::with_capacity(num_attrs as usize);
    let mut data_ranges: Vec<(u64, u64)> = Vec::with_capacity(num_attrs as usize);

    for _ in 0..num_attrs {
        let Some(min_end) = pos.checked_add(ATTR_ENTRY_HDR_SIZE) else {
            return false;
        };
        if min_end > attr_data_start {
            return false;
        }
        let p = pos as usize;
        let (Some(a_off), Some(a_len), Some(&namelen_byte)) =
            (read_be_u32(p), read_be_u32(p + 4), bytes.get(p + 10))
        else {
            return false;
        };
        let namelen = namelen_byte as usize;
        // XNU requires a non-empty, NUL-terminated UTF-8 name up to `XATTR_MAXNAMELEN` (127) + NUL.
        if !(2..=XATTR_MAX_NAME_WITH_NUL).contains(&namelen) {
            return false;
        }
        let name_start = p + ATTR_ENTRY_HDR_SIZE as usize;
        let name_end = name_start + namelen;
        if (name_end as u64) > attr_data_start {
            return false;
        }
        let Some(name_slice) = bytes.get(name_start..name_end) else {
            return false;
        };
        if name_slice[namelen - 1] != 0 {
            return false;
        }
        let name_body = &name_slice[..namelen - 1];
        if name_body.contains(&0) || std::str::from_utf8(name_body).is_err() {
            return false;
        }
        if !seen_names.insert(name_body) {
            return false;
        }

        let a_off = a_off as u64;
        let a_len = a_len as u64;
        let Some(a_end) = a_off.checked_add(a_len) else {
            return false;
        };
        if a_off < attr_data_start || a_end > attr_data_end {
            return false;
        }
        let Some(next_total_data) = total_attr_data_len.checked_add(a_len) else {
            return false;
        };
        total_attr_data_len = next_total_data;
        if a_len > 0 {
            data_ranges.push((a_off, a_end));
        }

        // XNU `ATTR_NEXT`: advance past the 4-byte-aligned entry record.
        let aligned_entry_len = ((ATTR_ENTRY_HDR_SIZE + namelen as u64) + 3) & !3;
        let Some(next_pos) = pos.checked_add(aligned_entry_len) else {
            return false;
        };
        if next_pos > attr_data_start {
            return false;
        }
        pos = next_pos;
    }

    // XNU requires attribute entries to cover the exact declared `data_length` (no uncovered
    // slack bytes inside `[attr_data_start, attr_data_end)`), and non-empty payloads must not
    // overlap.
    if total_attr_data_len != attr_data_len {
        return false;
    }
    data_ranges.sort_unstable_by_key(|&(start, _)| start);
    for pair in data_ranges.windows(2) {
        if pair[0].1 > pair[1].0 {
            return false;
        }
    }

    true
}

/// Returns `true` when `path` is a regular file (never a symlink or directory) whose contents
/// parse as a genuine macOS XNU AppleDouble v2 extended-attribute sidecar.
pub fn is_valid_macos_appledouble_file(path: &Path) -> bool {
    const ATTR_MAX_HDR_SIZE: usize = 65_536;

    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_file() {
        return false;
    }
    let file_size = meta.len();
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let read_target = file_size.min(ATTR_MAX_HDR_SIZE as u64) as usize;
    if read_target <= 4096 {
        let mut stack_buf = [0u8; 4096];
        let mut read_len = 0usize;
        while read_len < read_target {
            match file.read(&mut stack_buf[read_len..read_target]) {
                Ok(0) => break,
                Ok(n) => read_len += n,
                Err(_) => return false,
            }
        }
        is_valid_macos_appledouble_header(&stack_buf[..read_len], file_size)
    } else {
        let mut heap_buf = vec![0u8; read_target];
        let mut read_len = 0usize;
        while read_len < read_target {
            match file.read(&mut heap_buf[read_len..read_target]) {
                Ok(0) => break,
                Ok(n) => read_len += n,
                Err(_) => return false,
            }
        }
        is_valid_macos_appledouble_header(&heap_buf[..read_len], file_size)
    }
}

/// Returns `true` when `path` is a genuine macOS AppleDouble (`._<sibling>`) sidecar file on a
/// volume that lacks native extended attributes (`volume_has_native_xattrs == false`), paired
/// with an existing sibling in the same directory.
///
/// Always returns `false` on native-xattr volumes (APFS / HFS+) so unsealed `._*` files are
/// never ignored there.
pub fn is_appledouble_sidecar(path: &Path, volume_has_native_xattrs: bool) -> bool {
    if volume_has_native_xattrs {
        return false;
    }
    let Some(file_name) = path.file_name() else {
        return false;
    };
    let Some(sibling_name) = appledouble_sibling_name(file_name) else {
        return false;
    };
    let Some(parent) = path.parent() else {
        return false;
    };
    if fs::symlink_metadata(parent.join(sibling_name)).is_err() {
        return false;
    }
    is_valid_macos_appledouble_file(path)
}

/// Summary of entries copied or skipped by [`copy_dir_recursive_with_report`] and
/// [`copy_game_payload`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CopyDirReport {
    pub files_copied: usize,
    pub dirs_created: usize,
    pub symlinks_preserved: usize,
    pub symlinks_skipped_escaping: usize,
    pub symlinks_skipped_dangling: usize,
    pub symlinks_skipped_cycle: usize,
}

impl CopyDirReport {
    /// Total number of unsafe symlinks skipped during the copy.
    pub fn skipped_symlinks(&self) -> usize {
        self.symlinks_skipped_escaping
            + self.symlinks_skipped_dangling
            + self.symlinks_skipped_cycle
    }
}

struct PendingSymlink {
    src_path: PathBuf,
    dst_path: PathBuf,
    rel_path: PathBuf,
    rel_parent: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RelativeResolveError {
    Escaping,
    Dangling,
    Cycle,
}

#[derive(Debug, Clone)]
enum ResolveStep {
    CurDir,
    ParentDir,
    Normal(OsString),
}

fn push_relative_components(
    raw_target: &Path,
    front: bool,
    queue: &mut VecDeque<ResolveStep>,
) -> std::result::Result<(), RelativeResolveError> {
    if raw_target.as_os_str().is_empty() || raw_target.is_absolute() {
        return Err(RelativeResolveError::Escaping);
    }
    let mut steps = Vec::new();
    for comp in raw_target.components() {
        match comp {
            Component::Normal(s) => steps.push(ResolveStep::Normal(s.to_os_string())),
            Component::CurDir => steps.push(ResolveStep::CurDir),
            Component::ParentDir => steps.push(ResolveStep::ParentDir),
            Component::RootDir | Component::Prefix(_) => {
                return Err(RelativeResolveError::Escaping);
            }
        }
    }
    if front {
        for step in steps.into_iter().rev() {
            queue.push_front(step);
        }
    } else {
        queue.extend(steps);
    }
    Ok(())
}

/// Resolve `raw_target` component-by-component starting from `start_dir_canon` (inside
/// `root_canon`), expanding intermediate symlinks the same way POSIX does.
///
/// Rejects any symlink whose target (or any intermediate symlink it traverses) is absolute,
/// steps above `root_canon` via `..`, exceeds `MAX_SYMLINK_HOPS`, or hits a missing/non-regular
/// entry. Unlike pure lexical normalization, `..` following an intermediate directory symlink
/// resolves relative to that symlink's target rather than its link name.
fn verify_relative_resolution_within_root(
    root_canon: &Path,
    start_dir_canon: &Path,
    raw_target: &Path,
) -> std::result::Result<(), RelativeResolveError> {
    const MAX_SYMLINK_HOPS: usize = 40;
    let mut queue = VecDeque::new();
    push_relative_components(raw_target, false, &mut queue)?;

    let mut cur = start_dir_canon.to_path_buf();
    let mut hops = 0usize;

    while let Some(step) = queue.pop_front() {
        match step {
            ResolveStep::CurDir => {}
            ResolveStep::ParentDir => {
                if cur == root_canon {
                    return Err(RelativeResolveError::Escaping);
                }
                if !cur.pop() || !cur.starts_with(root_canon) {
                    return Err(RelativeResolveError::Escaping);
                }
            }
            ResolveStep::Normal(name) => {
                let next = cur.join(&name);
                let meta = fs::symlink_metadata(&next)
                    .map_err(|_| RelativeResolveError::Dangling)?;
                if meta.file_type().is_symlink() {
                    hops += 1;
                    if hops > MAX_SYMLINK_HOPS {
                        return Err(RelativeResolveError::Cycle);
                    }
                    let inter_target = fs::read_link(&next)
                        .map_err(|_| RelativeResolveError::Dangling)?;
                    push_relative_components(&inter_target, true, &mut queue)?;
                } else if meta.is_dir() {
                    cur = next;
                } else if meta.is_file() {
                    if !queue.is_empty() {
                        return Err(RelativeResolveError::Dangling);
                    }
                    cur = next;
                } else {
                    return Err(RelativeResolveError::Dangling);
                }
            }
        }
    }

    Ok(())
}

fn is_symlink_loop_error(err: &std::io::Error) -> bool {
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    {
        err.raw_os_error() == Some(62) // ELOOP
    }
    #[cfg(target_os = "linux")]
    {
        err.raw_os_error() == Some(40) // ELOOP
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "linux"
    )))]
    {
        let _ = err;
        false
    }
}

/// Returns `true` if adding a directory symlink located in `link_parent` pointing to
/// `link_target` would create a cycle in the destination directory graph given the
/// already-accepted acyclic directory symlinks `(parent_dir, target_dir)`.
fn creates_dir_cycle(
    link_parent: &Path,
    link_target: &Path,
    accepted_dir_links: &[(PathBuf, PathBuf)],
) -> bool {
    // Direct self/ancestor cycle (e.g. `loop -> .`, `sub/up -> ..`).
    if link_parent.starts_with(link_target) {
        return true;
    }
    let mut stack = vec![link_target.to_path_buf()];
    let mut visited = HashSet::new();
    visited.insert(link_target.to_path_buf());
    while let Some(cur) = stack.pop() {
        if link_parent.starts_with(&cur) {
            return true;
        }
        for (p, t) in accepted_dir_links {
            if p.starts_with(&cur) && visited.insert(t.clone()) {
                stack.push(t.clone());
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn walk_copy_dir(
    cur_src: &Path,
    cur_dst: &Path,
    rel_parent: &Path,
    dst_root_canon: &Path,
    skip_canon: Option<&Path>,
    src_has_native_xattrs: bool,
    skip_installers: bool,
    active_dirs: &mut HashSet<PathBuf>,
    pending_symlinks: &mut Vec<PendingSymlink>,
    report: &mut CopyDirReport,
) -> Result<()> {
    fs::create_dir_all(cur_dst)
        .with_context(|| format!("creating directory {}", cur_dst.display()))?;

    let mut entries: Vec<fs::DirEntry> = fs::read_dir(cur_src)
        .with_context(|| format!("reading directory {}", cur_src.display()))?
        .collect::<std::io::Result<Vec<_>>>()
        .with_context(|| format!("iterating directory {}", cur_src.display()))?;
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let name = entry.file_name();
        if name == ".DepotDownloader" || name == ".DS_Store" {
            continue;
        }
        let sp = entry.path();
        let dp = cur_dst.join(&name);
        let ft = entry
            .file_type()
            .with_context(|| format!("reading file type for {}", sp.display()))?;

        if ft.is_symlink() {
            // Never recurse through symlinks during directory copy; evaluate safety once
            // all real files and directories exist in `dst`.
            pending_symlinks.push(PendingSymlink {
                src_path: sp,
                dst_path: dp,
                rel_path: rel_parent.join(&name),
                rel_parent: rel_parent.to_path_buf(),
            });
            continue;
        }

        if ft.is_dir() {
            let sp_canon = fs::canonicalize(&sp)
                .with_context(|| format!("canonicalizing directory {}", sp.display()))?;
            if skip_canon.is_some_and(|skip| sp_canon == skip || sp_canon.starts_with(skip))
                || sp_canon == dst_root_canon
                || sp_canon.starts_with(dst_root_canon)
            {
                continue;
            }
            if !active_dirs.insert(sp_canon.clone()) {
                continue;
            }
            report.dirs_created += 1;
            let child_rel = rel_parent.join(&name);
            let res = walk_copy_dir(
                &sp,
                &dp,
                &child_rel,
                dst_root_canon,
                skip_canon,
                src_has_native_xattrs,
                skip_installers,
                active_dirs,
                pending_symlinks,
                report,
            );
            active_dirs.remove(&sp_canon);
            res?;
        } else if ft.is_file() {
            if skip_installers && crate::storage_opt::macos_installer(&rel_parent.join(&name)) {
                continue;
            }
            if is_appledouble_sidecar(&sp, src_has_native_xattrs) {
                continue;
            }
            if let Some(skip) = skip_canon {
                if fs::canonicalize(&sp).ok().as_deref() == Some(skip) {
                    continue;
                }
            }
            if dp.is_symlink() {
                let _ = fs::remove_file(&dp);
            }
            clone_or_copy(&sp, &dp)
                .with_context(|| format!("copying {} -> {}", sp.display(), dp.display()))?;
            report.files_copied += 1;
        }
    }
    Ok(())
}

/// Recursively copy `src` into `dst`, skipping `.DepotDownloader`, `.DS_Store`, and an optional
/// canonicalized path (`skip_canon`, e.g. an output `.app` located inside the source tree).
///
/// Symlinks are never followed during directory traversal:
/// - Dangling symlinks are skipped.
/// - Symlinks that escape `src` (or use absolute / root-escaping paths) are skipped.
/// - Symlinks that form loops (`ELOOP`, ancestor links, or mutual directory cycles) are skipped.
/// - Safe interior relative symlinks that resolve inside `src` without forming cycles are
///   preserved in `dst`.
pub fn copy_dir_recursive_with_report(
    src: &Path,
    dst: &Path,
    skip_canon: Option<&Path>,
) -> Result<CopyDirReport> {
    copy_tree(src, dst, skip_canon, false)
}

pub(crate) fn copy_macos_payload(src: &Path, dst: &Path) -> Result<CopyDirReport> {
    copy_tree(src, dst, None, true)
}

fn copy_tree(
    src: &Path,
    dst: &Path,
    skip_canon: Option<&Path>,
    skip_installers: bool,
) -> Result<CopyDirReport> {
    let src_root_canon = fs::canonicalize(src)
        .with_context(|| format!("canonicalizing source directory {}", src.display()))?;
    fs::create_dir_all(dst)
        .with_context(|| format!("creating destination directory {}", dst.display()))?;
    let dst_root_canon = fs::canonicalize(dst)
        .with_context(|| format!("canonicalizing destination directory {}", dst.display()))?;
    let src_has_native_xattrs = volume_supports_native_xattrs(&src_root_canon);

    let mut active_dirs = HashSet::new();
    active_dirs.insert(src_root_canon.clone());
    let mut pending_symlinks = Vec::new();
    let mut report = CopyDirReport::default();

    walk_copy_dir(
        src,
        dst,
        Path::new(""),
        &dst_root_canon,
        skip_canon,
        src_has_native_xattrs,
        skip_installers,
        &mut active_dirs,
        &mut pending_symlinks,
        &mut report,
    )?;

    pending_symlinks.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));

    let mut accepted_dir_links: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut created_symlinks: Vec<PathBuf> = Vec::new();

    for link in &pending_symlinks {
        let Ok(raw_target) = fs::read_link(&link.src_path) else {
            report.symlinks_skipped_dangling += 1;
            continue;
        };

        let canon_target = match fs::canonicalize(&link.src_path) {
            Ok(p) => p,
            Err(err) => {
                if is_symlink_loop_error(&err) {
                    report.symlinks_skipped_cycle += 1;
                } else {
                    report.symlinks_skipped_dangling += 1;
                }
                continue;
            }
        };

        if !canon_target.starts_with(&src_root_canon)
            || skip_canon.is_some_and(|skip| canon_target.starts_with(skip))
            || canon_target.starts_with(&dst_root_canon)
        {
            report.symlinks_skipped_escaping += 1;
            continue;
        }

        let src_parent_canon = src_root_canon.join(&link.rel_parent);
        if let Err(err) =
            verify_relative_resolution_within_root(&src_root_canon, &src_parent_canon, &raw_target)
        {
            match err {
                RelativeResolveError::Escaping => report.symlinks_skipped_escaping += 1,
                RelativeResolveError::Dangling => report.symlinks_skipped_dangling += 1,
                RelativeResolveError::Cycle => report.symlinks_skipped_cycle += 1,
            }
            continue;
        }

        let Ok(target_meta) = fs::metadata(&canon_target) else {
            report.symlinks_skipped_dangling += 1;
            continue;
        };
        if !target_meta.is_file() && !target_meta.is_dir() {
            report.symlinks_skipped_dangling += 1;
            continue;
        }

        let dst_parent_canon = dst_root_canon.join(&link.rel_parent);
        let Ok(target_rel_canon) = canon_target.strip_prefix(&src_root_canon) else {
            report.symlinks_skipped_escaping += 1;
            continue;
        };
        let dst_target_canon = dst_root_canon.join(target_rel_canon);

        if target_meta.is_dir() {
            if creates_dir_cycle(&dst_parent_canon, &dst_target_canon, &accepted_dir_links) {
                report.symlinks_skipped_cycle += 1;
                continue;
            }
        }

        #[cfg(unix)]
        {
            if link.dst_path.is_symlink() || link.dst_path.is_file() {
                let _ = fs::remove_file(&link.dst_path);
            }
            std::os::unix::fs::symlink(&raw_target, &link.dst_path).with_context(|| {
                format!(
                    "creating relative symlink {} -> {}",
                    link.dst_path.display(),
                    raw_target.display()
                )
            })?;
            if target_meta.is_dir() {
                accepted_dir_links.push((dst_parent_canon, dst_target_canon));
            }
            created_symlinks.push(link.dst_path.clone());
            report.symlinks_preserved += 1;
        }
        #[cfg(not(unix))]
        {
            let _ = (&dst_parent_canon, &dst_target_canon, &accepted_dir_links);
            report.symlinks_skipped_dangling += 1;
        }
    }

    // Post-copy fixed-point check: drop any preserved symlink in `dst` that dangles or escapes
    // `dst_root_canon` (e.g. a relative link chained through an intermediate link or directory
    // such as `.DepotDownloader` that was skipped).
    loop {
        let mut removed_any = false;
        created_symlinks.retain(|dp| {
            let ok = fs::canonicalize(dp)
                .map(|resolved| resolved.starts_with(&dst_root_canon))
                .unwrap_or(false);
            if !ok {
                let _ = fs::remove_file(dp);
                report.symlinks_preserved = report.symlinks_preserved.saturating_sub(1);
                report.symlinks_skipped_dangling += 1;
                removed_any = true;
                false
            } else {
                true
            }
        });
        if !removed_any {
            break;
        }
    }

    Ok(report)
}

/// Recursively copy `src` into `dst`, skipping `.DepotDownloader`, `.DS_Store`, unsafe symlinks,
/// and an optional canonicalized path (`skip_canon`, e.g. an output `.app` inside the source tree).
pub fn copy_dir_recursive(src: &Path, dst: &Path, skip_canon: Option<&Path>) -> Result<()> {
    copy_dir_recursive_with_report(src, dst, skip_canon)?;
    Ok(())
}

/// Replace `dst` with a fresh, self-contained copy of the game directory `src`.
///
/// Removes any stale file, symlink, or directory at `dst` first, then delegates to
/// [`copy_dir_recursive_with_report`] so escaping, dangling, and cyclic symlinks are skipped
/// while safe interior relative symlinks are preserved.
pub fn copy_game_payload(
    src: &Path,
    dst: &Path,
    skip_canon: Option<&Path>,
) -> Result<CopyDirReport> {
    if let Ok(meta) = fs::symlink_metadata(dst) {
        if meta.file_type().is_symlink() || meta.is_file() {
            fs::remove_file(dst)
                .with_context(|| format!("removing stale game payload {}", dst.display()))?;
        } else if meta.is_dir() {
            fs::remove_dir_all(dst)
                .with_context(|| format!("removing stale game payload {}", dst.display()))?;
        }
    }
    copy_dir_recursive_with_report(src, dst, skip_canon).with_context(|| {
        format!(
            "copying game assets from {} to {}",
            src.display(),
            dst.display()
        )
    })
}

/// Recursively copy non-symlink files from `src` to `dst`, skipping host-specific `*.mtl4a` files
/// and macOS AppleDouble (`._*`) sidecars on non-native-xattr volumes.
fn copy_dir_skip_mtl4a(src: &Path, dst: &Path, src_has_native_xattrs: bool) -> Result<usize> {
    fs::create_dir_all(dst)?;
    let mut count = 0usize;
    for entry in fs::read_dir(src)?.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let src_p = entry.path();
        let dst_p = dst.join(entry.file_name());
        if ft.is_dir() {
            count += copy_dir_skip_mtl4a(&src_p, &dst_p, src_has_native_xattrs)?;
        } else if ft.is_file() {
            if is_appledouble_sidecar(&src_p, src_has_native_xattrs) {
                continue;
            }
            if src_p
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mtl4a"))
            {
                continue;
            }
            clone_or_copy(&src_p, &dst_p)?;
            count += 1;
        }
    }
    Ok(count)
}

/// Copy portable Tier-1 shader caches (`ir*`, `pf2-*`, `manifest/`, `pso/pso_manifest/`) from `src_root`
/// into `dst_root`, deliberately skipping GPU/macOS-build-specific `*.mtl4a` archives so `.app`
/// bundles stay compact and 100% cross-Mac portable. Returns total files copied.
pub fn copy_portable_shader_cache(src_root: &Path, dst_root: &Path) -> Result<usize> {
    if !src_root.is_dir() {
        return Ok(0);
    }
    fs::create_dir_all(dst_root)
        .with_context(|| format!("creating {}", dst_root.display()))?;
    let src_has_native_xattrs = volume_supports_native_xattrs(src_root);

    let mut total = 0usize;
    for entry in fs::read_dir(src_root)?.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if dxil_metal::precompiled::namespace_policy(&name_str).is_some() || name_str == "manifest"
        {
            let dst_sub = dst_root.join(&name);
            let _ = fs::remove_dir_all(&dst_sub);
            total += copy_dir_skip_mtl4a(&entry.path(), &dst_sub, src_has_native_xattrs)?;
        }
    }

    let pso_manifest_src = src_root.join("pso/pso_manifest");
    if pso_manifest_src.is_dir() {
        let pso_manifest_dst = dst_root.join("pso/pso_manifest");
        let _ = fs::remove_dir_all(&pso_manifest_dst);
        total += copy_dir_skip_mtl4a(&pso_manifest_src, &pso_manifest_dst, src_has_native_xattrs)?;
    }

    Ok(total)
}

/// Copy only runtime-required Tier-1 IR shader caches (`ir*`, e.g. `.aw2s` / `.metallib`)
/// into an iOS `<App>.app/ShaderCache`.
///
/// iOS runs in `CacheOnly` mode and never executes offline DXIL prewarming or macOS PSO
/// manifest replay, so skipping `manifest/` (raw DXIL) and `pso/` saves ~130+ MB per bundle
/// with zero runtime impact.
pub fn copy_ios_shader_cache(src_root: &Path, dst_root: &Path) -> Result<usize> {
    if !src_root.is_dir() {
        return Ok(0);
    }
    fs::create_dir_all(dst_root)
        .with_context(|| format!("creating {}", dst_root.display()))?;
    let src_has_native_xattrs = volume_supports_native_xattrs(src_root);

    let mut total = 0usize;
    for entry in fs::read_dir(src_root)?.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        let name = entry.file_name();
        if name.to_string_lossy().starts_with("ir") {
            let dst_sub = dst_root.join(&name);
            let _ = fs::remove_dir_all(&dst_sub);
            total += copy_dir_skip_mtl4a(&entry.path(), &dst_sub, src_has_native_xattrs)?;
        }
    }

    Ok(total)
}

/// Inventory of portable shader files vs host-specific `*.mtl4a` archives inside a bundle's
/// `ShaderCache/` tree.
#[derive(Debug, Clone, Default)]
pub struct ShaderCacheScan {
    /// Count of `.aw2s` Tier-1 portable shader files.
    pub aw2s_files: usize,
    /// Count of all non-`*.mtl4a` regular files (including `.aw2s` and manifest files).
    pub portable_files: usize,
    /// Relative paths (stripped against `rel_base`) of any forbidden host-specific `*.mtl4a` files.
    pub mtl4a_files: Vec<String>,
}

/// Walk a bundle's `ShaderCache` directory without following symlinks and tally portable shader
/// files vs host-specific `*.mtl4a` archives.
pub fn scan_shader_cache(shader_cache_dir: &Path, rel_base: &Path) -> ShaderCacheScan {
    let volume_has_native_xattrs = volume_supports_native_xattrs(shader_cache_dir);
    scan_shader_cache_with_xattr_mode(shader_cache_dir, rel_base, volume_has_native_xattrs)
}

pub(crate) fn scan_shader_cache_with_xattr_mode(
    shader_cache_dir: &Path,
    rel_base: &Path,
    volume_has_native_xattrs: bool,
) -> ShaderCacheScan {
    let mut scan = ShaderCacheScan::default();
    if !shader_cache_dir.is_dir() {
        return scan;
    }
    let mut stack = vec![shader_cache_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        let entries: Vec<fs::DirEntry> = rd.flatten().collect();
        let sibling_names: HashSet<OsString> = if volume_has_native_xattrs {
            HashSet::new()
        } else {
            entries.iter().map(|e| e.file_name()).collect()
        };
        for entry in entries {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let p = entry.path();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                if !volume_has_native_xattrs
                    && appledouble_sibling_name(&entry.file_name())
                        .is_some_and(|sib| sibling_names.contains(&sib))
                    && is_valid_macos_appledouble_file(&p)
                {
                    continue;
                }
                let ext = p.extension().and_then(|s| s.to_str());
                if ext.is_some_and(|e| e.eq_ignore_ascii_case("mtl4a")) {
                    scan.mtl4a_files.push(
                        p.strip_prefix(rel_base)
                            .unwrap_or(&p)
                            .display()
                            .to_string(),
                    );
                } else {
                    scan.portable_files += 1;
                    if ext.is_some_and(|e| e.eq_ignore_ascii_case("aw2s")) {
                        scan.aw2s_files += 1;
                    }
                }
            }
        }
    }
    scan
}

/// The index owns the whole shader cache. A copied game directory or an
/// extra framework must not introduce a second cache or build tool.
pub(crate) fn check_sealed_extras(app: &Path, shader_cache: &Path) -> Result<()> {
    let contents = app.join("Contents");
    let vulkan = contents.join(dxil_metal::vulkan_bundle::ROOT).exists();
    let mut dirs = vec![app.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let file = entry.path();
            if file == shader_cache {
                continue;
            }
            if entry.file_type()?.is_dir() {
                dirs.push(file);
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if vulkan
                && (name.ends_with(".request-v1.json")
                    || name.ends_with(".linked-v1.json")
                    || (name == "libmoltenvk.dylib"
                        && file != contents.join(dxil_metal::vulkan_bundle::DRIVER))
                    || matches!(
                        name.as_str(),
                        "vulkan-store"
                            | "glslangvalidator"
                            | "spirv-cross"
                            | "spirv-opt"
                            | "metal"
                            | "metallib"
                            | "dxc"
                    ))
            {
                bail!(
                    "unexpected Vulkan packaging input or tool: {}",
                    file.display()
                );
            }
            if name.ends_with(".mtl4a")
                || name.ends_with(".aw2s")
                || matches!(
                    name.as_str(),
                    "dxil-metald" | "libmetalirconverter.dylib" | "libdxilconv.dylib"
                )
            {
                bail!(
                    "unexpected shader or build artifact outside the sealed inventory: {}",
                    file.display()
                );
            }
        }
    }
    Ok(())
}

pub(crate) fn cargo_target_dir(workspace_root: &Path) -> PathBuf {
    workspace_root.join(std::env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into()))
}

/// Locate an existing host `port-runner` binary (`$PORT_RUNNER`, newest built artifact in
/// `target/`, or sibling of `current_exe()`), building a debug `aarch64-apple-darwin` binary
/// via `cargo` if none is present.
pub fn find_or_build_host_port_runner(workspace_root: &Path) -> Result<PathBuf> {
    if crate::runtime_sdk::is_sdk(workspace_root) {
        return build_release_binary(workspace_root, "port-runner");
    }
    if let Some(p) = std::env::var_os("PORT_RUNNER").filter(|v| !v.is_empty()) {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Ok(pb);
        }
    }
    let target = cargo_target_dir(workspace_root);
    let mut candidates = vec![
        target.join("aarch64-apple-darwin/release/port-runner"),
        target.join("release/port-runner"),
        target.join("aarch64-apple-darwin/debug/port-runner"),
        target.join("debug/port-runner"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("port-runner"));
        }
    }
    let mut existing: Vec<(PathBuf, std::time::SystemTime)> = candidates
        .into_iter()
        .filter(|p| p.is_file())
        .map(|p| {
            let mt = fs::metadata(&p)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            (p, mt)
        })
        .collect();
    if !existing.is_empty() {
        existing.sort_by_key(|(_, mt)| std::cmp::Reverse(*mt));
        return Ok(existing.remove(0).0);
    }
    build_host_port_runner(workspace_root)
}

/// For cross-compilation, use the same source revision as the destination
/// reader even if a different host runner happens to have a newer mtime.
pub(crate) fn build_host_port_runner(workspace_root: &Path) -> Result<PathBuf> {
    if crate::runtime_sdk::is_sdk(workspace_root) {
        return build_release_binary(workspace_root, "port-runner");
    }
    let status = Command::new("cargo")
        .current_dir(workspace_root)
        .args([
            "build",
            "-p",
            "port-loader",
            "--bin",
            "port-runner",
            "--target",
            "aarch64-apple-darwin",
        ])
        .status()
        .context("building host port-runner via cargo")?;
    if !status.success() {
        bail!("failed to build port-runner (cargo exited with {status})");
    }
    let binary = cargo_target_dir(workspace_root).join("aarch64-apple-darwin/debug/port-runner");
    anyhow::ensure!(binary.is_file(), "missing host runner {}", binary.display());
    Ok(binary)
}

/// A failed release build must never silently ship an older artifact.
pub fn find_or_build_release_binary(workspace_root: &Path, bin_name: &str) -> Result<PathBuf> {
    build_release_binary(workspace_root, bin_name)
}

/// A precompiled release must run exactly the current cache reader and helper.
pub(crate) fn build_release_binary(workspace_root: &Path, bin_name: &str) -> Result<PathBuf> {
    use crate::runtime_sdk::{artifact, env_path, is_sdk};
    let external = match bin_name {
        "port-runner" => env_path("PORT_RUNNER"),
        "port-game-launcher" => env_path("PORT_GAME_LAUNCHER"),
        _ => None,
    };
    if is_sdk(workspace_root) || external.is_some() {
        return artifact(workspace_root, &format!("bin/{bin_name}"), external);
    }
    if bin_name == "port-game-launcher" {
        let sibling = std::env::current_exe()?.with_file_name(bin_name);
        if sibling.is_file() {
            return Ok(sibling);
        }
        anyhow::ensure!(
            crate::runtime_sdk::checkout(workspace_root),
            "provide PORT_GAME_LAUNCHER or a Runtime SDK"
        );
    }
    let pkg = match bin_name {
        "dxil-metald" => "dxil-metal",
        "port-factory" | "port-game-launcher" => "port-factory",
        _ => "port-loader",
    };
    let mut cargo = Command::new("cargo");
    if bin_name == "port-game-launcher" {
        cargo.env("MACOSX_DEPLOYMENT_TARGET", "27.0");
    }
    let status = cargo
        .current_dir(workspace_root)
        .args([
            "build",
            "--release",
            "--target",
            "aarch64-apple-darwin",
            "-p",
            pkg,
            "--bin",
            bin_name,
        ])
        .status()?;
    anyhow::ensure!(status.success(), "release build of {bin_name} failed ({status})");
    let binary = cargo_target_dir(workspace_root)
        .join("aarch64-apple-darwin/release")
        .join(bin_name);
    anyhow::ensure!(binary.is_file(), "missing release binary {}", binary.display());
    Ok(binary)
}

/// Minimal macOS entitlements plist for bundled `port-runner` and outer `.app`
/// executables: grants ONLY `com.apple.security.cs.allow-jit` (required by
/// `x86-runtime`'s `MAP_JIT` ARM64 block pages under Hardened Runtime) and zero
/// broad filesystem, library-validation, DYLD, camera, microphone, or AppleEvents
/// exceptions.
pub fn generate_macos_runtime_entitlements_plist() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>com.apple.security.cs.allow-jit</key>
    <true/>
</dict>
</plist>
"#
}

pub(crate) const LIBRARY_VALIDATION_EXCEPTION: &str = "com.apple.security.cs.disable-library-validation";

pub(crate) fn runner_entitlements(allow_steam_ipc: bool) -> String {
    let base = generate_macos_runtime_entitlements_plist();
    if allow_steam_ipc {
        base.replace("</dict>", &format!("    <key>{LIBRARY_VALIDATION_EXCEPTION}</key><true/>\n</dict>"))
    } else {
        base.to_owned()
    }
}

/// Code-signing configuration for macOS `.app` bundles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacOsSignOptions {
    /// Signing identity passed to `codesign --sign <identity>` (`"-"` for ad-hoc).
    pub identity: String,
    /// Enable Hardened Runtime (`--options runtime`) on executables. Enabled
    /// automatically for non-ad-hoc certificate identities; disabled for ad-hoc
    /// signatures because ad-hoc binaries have no Team ID and Library Validation
    /// would reject `dlopen` of bundled dylibs.
    pub hardened_runtime: bool,
    /// Include Apple secure timestamp (`--timestamp`), required for Developer ID
    /// notarization.
    pub timestamp: bool,
}

impl MacOsSignOptions {
    /// Build honest macOS signing options for a resolved signing identity.
    pub fn for_identity(identity: &str) -> Self {
        let trimmed = identity.trim();
        let is_adhoc = trimmed.is_empty() || trimmed == "-";
        let is_developer_id = !is_adhoc && trimmed.contains("Developer ID");
        Self {
            identity: if is_adhoc {
                "-".to_string()
            } else {
                trimmed.to_string()
            },
            hardened_runtime: !is_adhoc,
            timestamp: is_developer_id,
        }
    }

    pub fn is_ad_hoc(&self) -> bool {
        self.identity == "-"
    }

    /// Human-readable summary of signing mode and honest Gatekeeper expectation.
    pub fn describe(&self) -> String {
        if self.is_ad_hoc() {
            "ad-hoc (-) + allow-jit (first launch on another Mac: System Settings -> Privacy & Security -> Open Anyway)".to_string()
        } else if self.timestamp {
            format!(
                "{} (Hardened Runtime + timestamp + allow-jit; ready for notarytool)",
                self.identity
            )
        } else {
            format!(
                "{} (Hardened Runtime + allow-jit)",
                self.identity
            )
        }
    }
}

/// Resolve the macOS signing identity from an explicit CLI argument, falling
/// back to `PORT_CODESIGN_IDENTITY`, and defaulting to ad-hoc (`"-"`).
pub fn resolve_macos_codesign_identity(explicit: Option<&str>) -> Result<String> {
    if let Some(raw) = explicit {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            bail!("--sign-identity must not be empty (pass '-' for ad-hoc signing)");
        }
        return Ok(trimmed.to_string());
    }
    if let Some(env_id) = std::env::var_os("PORT_CODESIGN_IDENTITY") {
        let s = env_id.to_string_lossy();
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    Ok("-".to_string())
}

/// Sign a macOS Mach-O binary, dylib, or `.app` bundle with [`MacOsSignOptions`]
/// and optional entitlements plist.
///
/// Set `is_executable = false` for `.dylib` libraries (no `--options runtime`,
/// no entitlements — matching Apple's macOS 15+ `codesign` default).
pub fn codesign_macos_target(
    path: &Path,
    opts: &MacOsSignOptions,
    entitlements: Option<&Path>,
    is_executable: bool,
) -> Result<()> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, opts, entitlements, is_executable);
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("codesign");
        cmd.args(["--force", "--sign", &opts.identity]);
        if is_executable && opts.hardened_runtime {
            cmd.args(["--options", "runtime"]);
        }
        if opts.timestamp {
            cmd.arg("--timestamp");
        }
        if is_executable {
            if let Some(ent) = entitlements.filter(|p| p.is_file()) {
                cmd.arg("--entitlements").arg(ent);
            }
        }
        cmd.arg(path);
        let out = cmd
            .output()
            .with_context(|| format!("running codesign on {}", path.display()))?;
        if !out.status.success() {
            bail!(
                "codesign ({}) failed on {} (status {}): {}",
                opts.identity,
                path.display(),
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(())
    }
}

/// Best-effort ad-hoc `codesign --force --sign - <path>`.
pub fn codesign_ad_hoc(path: &Path) {
    let _ = Command::new("codesign")
        .args(["--force", "--sign", "-"])
        .arg(path)
        .status();
}

/// Ad-hoc `codesign --force --sign - <path>`, returning an error if `codesign` fails.
pub fn codesign_ad_hoc_checked(path: &Path) -> Result<()> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("codesign")
            .args(["--force", "--sign", "-"])
            .arg(path)
            .output()
            .with_context(|| format!("running codesign on {}", path.display()))?;
        if !out.status.success() {
            bail!(
                "codesign --force --sign - {} failed (status {}): {}",
                path.display(),
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(())
    }
}

/// Sign `path` with the given `codesign` identity and optional entitlements plist.
pub fn codesign_with_identity(
    path: &Path,
    identity: &str,
    entitlements: Option<&Path>,
) -> Result<Output> {
    let mut cmd = Command::new("codesign");
    cmd.args(["--force", "--sign", identity]);
    if let Some(ent) = entitlements.filter(|p| p.is_file()) {
        cmd.arg("--entitlements").arg(ent);
    }
    cmd.arg(path);
    cmd.output()
        .with_context(|| format!("running codesign on {}", path.display()))
}

/// Verify a bundle's code signature via `codesign --verify --deep --strict <path>`.
pub fn codesign_verify_deep_strict(path: &Path) -> std::io::Result<Output> {
    Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(path)
        .output()
}

/// Run `otool [-arch <arch>] -L <macho_path>` and return the linked library paths.
pub fn otool_linked_libs(macho_path: &Path, arch: Option<&str>) -> std::io::Result<Option<Vec<String>>> {
    let mut cmd = Command::new("otool");
    if let Some(a) = arch {
        cmd.args(["-arch", a]);
    }
    let out = cmd.arg("-L").arg(macho_path).output()?;
    if !out.status.success() {
        return Ok(None);
    }
    let mut deps = Vec::new();
    for raw in String::from_utf8_lossy(&out.stdout).lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.ends_with(':') {
            continue;
        }
        let dep = trimmed
            .split(" (compatibility version")
            .next()
            .unwrap_or(trimmed)
            .trim();
        if !dep.is_empty() {
            deps.push(dep.to_string());
        }
    }
    Ok(Some(deps))
}

/// Run `otool [-arch <arch>] -D <macho_path>` and return the dylib's own install name(s).
pub fn otool_install_names(macho_path: &Path, arch: Option<&str>) -> BTreeSet<String> {
    let mut cmd = Command::new("otool");
    if let Some(a) = arch {
        cmd.args(["-arch", a]);
    }
    cmd.arg("-D")
        .arg(macho_path)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.ends_with(':'))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn precompiled_app_rejects_host_archives_outside_the_index() {
        let tmp = TempDirGuard::create_unique("precompiled-app").unwrap();
        let cache = tmp.path().join("ShaderCache");
        fs::create_dir(&cache).unwrap();
        fs::write(cache.join("included.aw2s"), []).unwrap();
        let game = tmp.path().join("Game/nested");
        fs::create_dir_all(&game).unwrap();
        check_sealed_extras(tmp.path(), &cache).unwrap();
        for name in ["host.mtl4a", "unlisted.aw2s", "libdxilconv.dylib", "dxil-metald"] {
            let file = game.join(name);
            fs::write(&file, []).unwrap();
            assert!(check_sealed_extras(tmp.path(), &cache).is_err());
            fs::remove_file(file).unwrap();
        }
    }

    #[test]
    fn extract_plist_string_finds_key_value_and_handles_missing() {
        let xml = r#"
<dict>
    <key>CFBundleIdentifier</key>
    <string>com.portfactory.demo</string>
    <key>CFBundleExecutable</key>
    <string> DemoApp </string>
</dict>"#;
        assert_eq!(
            extract_plist_string(xml, "CFBundleIdentifier").as_deref(),
            Some("com.portfactory.demo")
        );
        assert_eq!(
            extract_plist_string(xml, "CFBundleExecutable").as_deref(),
            Some("DemoApp")
        );
        assert_eq!(extract_plist_string(xml, "MissingKey"), None);
    }

    #[test]
    fn macos_payload_clone_and_existing_file_fallback() {
        let t = TempDirGuard::create_unique("mac-clone").unwrap();
        let src = t.path().join("src");
        let dst = t.path().join("Game");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("data.pak"), b"untouched").unwrap();
        copy_macos_payload(&src, &dst).unwrap();
        fs::write(dst.join("data.pak"), b"edit").unwrap();
        assert_eq!(fs::read(src.join("data.pak")).unwrap(), b"untouched");
        copy_macos_payload(&src, &dst).unwrap();
        assert_eq!(fs::read(dst.join("data.pak")).unwrap(), b"untouched");
    }

    #[test]
    fn temp_dir_guard_cleans_up_on_drop() {
        let path = {
            let guard = TempDirGuard::create_unique("port-factory-common-test").unwrap();
            let p = guard.path().to_path_buf();
            assert!(p.is_dir());
            fs::write(p.join("probe.txt"), b"ok").unwrap();
            p
        };
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn copy_game_payload_filters_unsafe_symlinks_and_preserves_safe_relative_links() {
        use std::os::unix::fs::symlink;

        let root = TempDirGuard::create_unique("port-factory-copy-symlinks").unwrap();
        let outside_dir = root.path().join("outside");
        let game_dir = root.path().join("game_src");
        let dst_dir = root.path().join("game_dst");

        fs::create_dir_all(&outside_dir).unwrap();
        fs::create_dir_all(game_dir.join("data")).unwrap();
        fs::create_dir_all(game_dir.join("sub")).unwrap();
        fs::create_dir_all(game_dir.join("dir_a")).unwrap();
        fs::create_dir_all(game_dir.join("dir_b")).unwrap();
        fs::create_dir_all(game_dir.join(".DepotDownloader")).unwrap();

        let outside_secret = outside_dir.join("secret.txt");
        fs::write(&outside_secret, b"OUTSIDE_SECRET").unwrap();
        fs::write(game_dir.join("Game.exe"), b"MZ").unwrap();
        fs::write(game_dir.join("data/real.txt"), b"REAL_DATA").unwrap();
        fs::write(game_dir.join("sub/nested.txt"), b"NESTED").unwrap();
        fs::write(game_dir.join(".DepotDownloader/meta.bin"), b"META").unwrap();
        fs::write(game_dir.join(".DS_Store"), b"DS").unwrap();

        // 1. Escaping symlinks (relative escape, absolute escape, absolute-into-src, root-bounce).
        symlink("../outside/secret.txt", game_dir.join("escape_rel.txt")).unwrap();
        symlink(&outside_secret, game_dir.join("escape_abs.txt")).unwrap();
        symlink(&outside_dir, game_dir.join("escape_dir")).unwrap();
        symlink(
            fs::canonicalize(game_dir.join("data/real.txt")).unwrap(),
            game_dir.join("escape_abs_inside.txt"),
        )
        .unwrap();
        symlink(
            "../game_src/data/real.txt",
            game_dir.join("escape_bounce.txt"),
        )
        .unwrap();

        // 2. Dangling symlinks + links chained through skipped entries.
        symlink("missing_target.txt", game_dir.join("dangling.txt")).unwrap();
        symlink(
            "escape_abs_inside.txt",
            game_dir.join("chained_to_skipped.txt"),
        )
        .unwrap();
        symlink(
            ".DepotDownloader/meta.bin",
            game_dir.join("chained_to_depot.txt"),
        )
        .unwrap();

        // 3. Cycles (self dir loop, ancestor dir loop, mutual ELOOP links, mutual dir cycle).
        symlink(".", game_dir.join("self_dir_loop")).unwrap();
        symlink("..", game_dir.join("sub/ancestor_loop")).unwrap();
        symlink("eloop_b", game_dir.join("eloop_a")).unwrap();
        symlink("eloop_a", game_dir.join("eloop_b")).unwrap();
        symlink("../dir_b", game_dir.join("dir_a/to_b")).unwrap();
        symlink("../dir_a", game_dir.join("dir_b/to_a")).unwrap();

        // 4. Safe interior relative symlinks (file, parent-relative file, acyclic directory).
        symlink("data/real.txt", game_dir.join("safe_file_link.txt")).unwrap();
        symlink("../data/real.txt", game_dir.join("sub/safe_parent_file.txt")).unwrap();
        symlink("../data", game_dir.join("sub/safe_dir_link")).unwrap();

        // Seed a stale symlink at `dst_dir` to ensure `copy_game_payload` replaces it cleanly.
        symlink(&outside_dir, &dst_dir).unwrap();

        let report = copy_game_payload(&game_dir, &dst_dir, None).unwrap();

        // Regular files copied; metadata stripped.
        assert_eq!(fs::read(dst_dir.join("Game.exe")).unwrap(), b"MZ");
        assert_eq!(fs::read(dst_dir.join("data/real.txt")).unwrap(), b"REAL_DATA");
        assert_eq!(fs::read(dst_dir.join("sub/nested.txt")).unwrap(), b"NESTED");
        assert!(fs::symlink_metadata(dst_dir.join(".DepotDownloader")).is_err());
        assert!(fs::symlink_metadata(dst_dir.join(".DS_Store")).is_err());

        // All escaping, dangling, chained-to-skipped, and self/ancestor/ELOOP symlinks skipped.
        for skipped in [
            "escape_rel.txt",
            "escape_abs.txt",
            "escape_dir",
            "escape_abs_inside.txt",
            "escape_bounce.txt",
            "dangling.txt",
            "chained_to_skipped.txt",
            "chained_to_depot.txt",
            "self_dir_loop",
            "sub/ancestor_loop",
            "eloop_a",
            "eloop_b",
        ] {
            assert!(
                fs::symlink_metadata(dst_dir.join(skipped)).is_err(),
                "unsafe symlink {skipped} should have been skipped"
            );
        }

        // Mutual directory cycle must be broken (`dir_a/to_b` is processed first, so `dir_b/to_a` is skipped).
        assert!(
            fs::symlink_metadata(dst_dir.join("dir_b/to_a")).is_err(),
            "cycle-closing link dir_b/to_a must be skipped"
        );
        assert!(
            !dst_dir.join("dir_a/to_b/to_a").exists(),
            "mutual directory cycle must not remain traversable"
        );

        // Safe interior relative symlinks are preserved as relative symlinks resolving inside `dst_dir`.
        let dst_canon = fs::canonicalize(&dst_dir).unwrap();
        for (rel, expected_raw) in [
            ("safe_file_link.txt", "data/real.txt"),
            ("sub/safe_parent_file.txt", "../data/real.txt"),
            ("sub/safe_dir_link", "../data"),
        ] {
            let p = dst_dir.join(rel);
            let meta = fs::symlink_metadata(&p)
                .unwrap_or_else(|e| panic!("expected safe link {rel} to be preserved: {e}"));
            assert!(meta.file_type().is_symlink(), "{rel} should remain a symlink");
            assert_eq!(fs::read_link(&p).unwrap(), Path::new(expected_raw));
            let resolved = fs::canonicalize(&p).unwrap();
            assert!(
                resolved.starts_with(&dst_canon),
                "preserved symlink {rel} resolved outside dst: {}",
                resolved.display()
            );
        }
        assert_eq!(
            fs::read(dst_dir.join("safe_file_link.txt")).unwrap(),
            b"REAL_DATA"
        );
        assert_eq!(
            fs::read(dst_dir.join("sub/safe_parent_file.txt")).unwrap(),
            b"REAL_DATA"
        );
        assert_eq!(
            fs::read(dst_dir.join("sub/safe_dir_link/real.txt")).unwrap(),
            b"REAL_DATA"
        );

        assert_eq!(report.files_copied, 3);
        assert_eq!(report.symlinks_preserved, 4); // 3 safe links + acyclic `dir_a/to_b`
        assert_eq!(report.symlinks_skipped_escaping, 6);
        assert_eq!(report.symlinks_skipped_dangling, 2);
        assert_eq!(report.symlinks_skipped_cycle, 5);
    }

    #[cfg(unix)]
    #[test]
    fn copy_game_payload_preserves_relative_symlink_with_parent_dir_after_dir_symlink() {
        use std::os::unix::fs::symlink;

        let root = TempDirGuard::create_unique("port-factory-copy-symlink-dotdot").unwrap();
        let game_dir = root.path().join("game_src");
        let dst_dir = root.path().join("game_dst");

        fs::create_dir_all(game_dir.join("a")).unwrap();
        fs::create_dir_all(game_dir.join("c")).unwrap();
        fs::create_dir_all(game_dir.join("b/deep/nested")).unwrap();
        fs::write(game_dir.join("link"), b"ROOT_LINK_FILE").unwrap();
        fs::write(game_dir.join("b/target.txt"), b"DEEP_TARGET").unwrap();

        // Valid relative symlinks where `..` follows an intermediate directory symlink:
        // - `a/link` has lexical path `a/link` (equal to itself), yet resolves to root `link`.
        // - `a/deep_target` lexically underflows root, yet resolves strictly inside root.
        symlink("../c", game_dir.join("a/alias")).unwrap();
        symlink("alias/../link", game_dir.join("a/link")).unwrap();
        symlink("../b/deep/nested", game_dir.join("a/deep_alias")).unwrap();
        symlink(
            "deep_alias/../../../b/target.txt",
            game_dir.join("a/deep_target"),
        )
        .unwrap();

        // Still unsafe through the intermediate directory symlink:
        // - `a/loop_via_alias` resolves to the payload root (ancestor of `a/`) -> cycle.
        // - `a/bounce_via_alias` steps above payload root and bounces back in -> escaping.
        symlink("alias/..", game_dir.join("a/loop_via_alias")).unwrap();
        symlink(
            "alias/../../game_src/link",
            game_dir.join("a/bounce_via_alias"),
        )
        .unwrap();

        let report = copy_game_payload(&game_dir, &dst_dir, None).unwrap();
        let dst_canon = fs::canonicalize(&dst_dir).unwrap();

        let preserved_link = dst_dir.join("a/link");
        assert!(
            fs::symlink_metadata(&preserved_link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "a/link should be preserved as a symlink"
        );
        assert_eq!(fs::read_link(&preserved_link).unwrap(), Path::new("alias/../link"));
        assert_eq!(fs::canonicalize(&preserved_link).unwrap(), dst_canon.join("link"));
        assert_eq!(fs::read(&preserved_link).unwrap(), b"ROOT_LINK_FILE");

        let preserved_deep = dst_dir.join("a/deep_target");
        assert!(
            fs::symlink_metadata(&preserved_deep)
                .unwrap()
                .file_type()
                .is_symlink(),
            "a/deep_target should be preserved as a symlink"
        );
        assert_eq!(
            fs::canonicalize(&preserved_deep).unwrap(),
            dst_canon.join("b/target.txt")
        );
        assert_eq!(fs::read(&preserved_deep).unwrap(), b"DEEP_TARGET");

        assert!(
            fs::symlink_metadata(dst_dir.join("a/loop_via_alias")).is_err(),
            "ancestor directory cycle through alias must still be skipped"
        );
        assert!(
            fs::symlink_metadata(dst_dir.join("a/bounce_via_alias")).is_err(),
            "root-escaping bounce through alias must still be skipped"
        );

        assert_eq!(report.files_copied, 2);
        assert_eq!(report.symlinks_preserved, 4);
        assert_eq!(report.symlinks_skipped_escaping, 1);
        assert_eq!(report.symlinks_skipped_dangling, 0);
        assert_eq!(report.symlinks_skipped_cycle, 1);
    }

    pub(crate) fn make_synthetic_macos_appledouble() -> Vec<u8> {
        let mut buf = vec![0u8; 4096];
        buf[0..4].copy_from_slice(&0x0005_1607u32.to_be_bytes()); // ADH_MAGIC
        buf[4..8].copy_from_slice(&0x0002_0000u32.to_be_bytes()); // ADH_VERSION
        buf[8..24].copy_from_slice(b"Mac OS X        "); // ADH_MACOSX
        buf[24..26].copy_from_slice(&2u16.to_be_bytes()); // num_entries = 2
        // Entry 0: AD_FINDERINFO (id=9, off=50, len=3760)
        buf[26..30].copy_from_slice(&9u32.to_be_bytes());
        buf[30..34].copy_from_slice(&50u32.to_be_bytes());
        buf[34..38].copy_from_slice(&3760u32.to_be_bytes());
        // Entry 1: AD_RESOURCE (id=2, off=3810, len=286)
        buf[38..42].copy_from_slice(&2u32.to_be_bytes());
        buf[42..46].copy_from_slice(&3810u32.to_be_bytes());
        buf[46..50].copy_from_slice(&286u32.to_be_bytes());
        // XNU attr_header_t @ offset 84 (36 bytes -> ends at 120)
        buf[84..88].copy_from_slice(b"ATTR");
        buf[92..96].copy_from_slice(&3810u32.to_be_bytes()); // total_size
        buf[96..100].copy_from_slice(&152u32.to_be_bytes()); // data_start
        buf[100..104].copy_from_slice(&11u32.to_be_bytes()); // data_length
        buf[118..120].copy_from_slice(&1u16.to_be_bytes()); // num_attrs
        // Entry 0 (`attr_entry_t` @ offset 120): com.apple.provenance (11 bytes @ 152)
        let name = b"com.apple.provenance\0";
        buf[120..124].copy_from_slice(&152u32.to_be_bytes()); // offset
        buf[124..128].copy_from_slice(&11u32.to_be_bytes()); // length
        buf[128..130].copy_from_slice(&0u16.to_be_bytes()); // flags
        buf[130] = name.len() as u8; // namelen = 21
        buf[131..131 + name.len()].copy_from_slice(name);
        buf[152..163].copy_from_slice(&[0x01, 0x02, 0x00, 0x8d, 0xb8, 0x5b, 0x7b, 0xf7, 0xfd, 0x98, 0xa0]);
        buf
    }

    #[test]
    fn appledouble_header_and_sidecar_validation_is_strict() {
        let valid = make_synthetic_macos_appledouble();
        assert!(is_valid_macos_appledouble_header(&valid, valid.len() as u64));

        // Reject trailing payload bytes smuggled after the AppleDouble container.
        assert!(!is_valid_macos_appledouble_header(&valid, (valid.len() + 1) as u64));

        // Reject corrupted ATTR magic, wrong ADH magic, and 0/1-entry headers.
        let mut bad_attr = valid.clone();
        bad_attr[84..88].copy_from_slice(b"\0\0\0\0");
        assert!(!is_valid_macos_appledouble_header(&bad_attr, bad_attr.len() as u64));

        let mut bad_magic = valid.clone();
        bad_magic[0] = 0xFF;
        assert!(!is_valid_macos_appledouble_header(&bad_magic, bad_magic.len() as u64));

        let mut one_entry = valid.clone();
        one_entry[24..26].copy_from_slice(&1u16.to_be_bytes());
        assert!(!is_valid_macos_appledouble_header(&one_entry, one_entry.len() as u64));

        // Reject invalid embedded xattr table entries (Codex P2 regression checks).
        let mut bogus_count = valid.clone();
        bogus_count[118..120].copy_from_slice(&u16::MAX.to_be_bytes());
        assert!(!is_valid_macos_appledouble_header(&bogus_count, bogus_count.len() as u64));

        let mut bogus_off_len = valid.clone();
        bogus_off_len[120..124].copy_from_slice(&u32::MAX.to_be_bytes());
        bogus_off_len[124..128].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(!is_valid_macos_appledouble_header(&bogus_off_len, bogus_off_len.len() as u64));

        let mut missing_nul = valid.clone();
        missing_nul[151] = b'x'; // overwrite trailing NUL of com.apple.provenance
        assert!(!is_valid_macos_appledouble_header(&missing_nul, missing_nul.len() as u64));

        let mut embedded_nul = valid.clone();
        embedded_nul[135] = 0; // embedded NUL inside name
        assert!(!is_valid_macos_appledouble_header(&embedded_nul, embedded_nul.len() as u64));

        let mut invalid_utf8 = valid.clone();
        invalid_utf8[131] = 0xFF;
        assert!(!is_valid_macos_appledouble_header(&invalid_utf8, invalid_utf8.len() as u64));

        let mut empty_name = valid.clone();
        empty_name[130] = 1; // namelen = 1 (just NUL)
        empty_name[131] = 0;
        assert!(!is_valid_macos_appledouble_header(&empty_name, empty_name.len() as u64));

        let mut zero_attrs_nonzero_len = valid.clone();
        zero_attrs_nonzero_len[118..120].copy_from_slice(&0u16.to_be_bytes());
        assert!(!is_valid_macos_appledouble_header(
            &zero_attrs_nonzero_len,
            zero_attrs_nonzero_len.len() as u64
        ));

        let mut zero_attrs_clean = valid.clone();
        zero_attrs_clean[96..100].copy_from_slice(&120u32.to_be_bytes()); // data_start = 120
        zero_attrs_clean[100..104].copy_from_slice(&0u32.to_be_bytes()); // data_length = 0
        zero_attrs_clean[118..120].copy_from_slice(&0u16.to_be_bytes()); // num_attrs = 0
        assert!(is_valid_macos_appledouble_header(
            &zero_attrs_clean,
            zero_attrs_clean.len() as u64
        ));

        // Two valid non-overlapping xattr entries pass; overlapping or duplicate names fail.
        let mut two_attrs = valid.clone();
        let name2 = b"com.apple.test\0";
        two_attrs[96..100].copy_from_slice(&180u32.to_be_bytes()); // data_start = 180
        two_attrs[100..104].copy_from_slice(&15u32.to_be_bytes()); // data_length = 11 + 4
        two_attrs[118..120].copy_from_slice(&2u16.to_be_bytes()); // num_attrs = 2
        // Entry 0 @ 120..152 -> data @ 180..191
        two_attrs[120..124].copy_from_slice(&180u32.to_be_bytes());
        two_attrs[124..128].copy_from_slice(&11u32.to_be_bytes());
        // Entry 1 @ 152..180 (11 + 15 = 26 -> aligned 28) -> data @ 191..195
        two_attrs[152..156].copy_from_slice(&191u32.to_be_bytes());
        two_attrs[156..160].copy_from_slice(&4u32.to_be_bytes());
        two_attrs[160..162].copy_from_slice(&0u16.to_be_bytes());
        two_attrs[162] = name2.len() as u8;
        two_attrs[163..163 + name2.len()].copy_from_slice(name2);
        assert!(is_valid_macos_appledouble_header(&two_attrs, two_attrs.len() as u64));

        let mut overlapping_attrs = two_attrs.clone();
        overlapping_attrs[152..156].copy_from_slice(&190u32.to_be_bytes()); // overlaps 180..191
        assert!(!is_valid_macos_appledouble_header(
            &overlapping_attrs,
            overlapping_attrs.len() as u64
        ));

        let mut dup_name = two_attrs.clone();
        let name1 = b"com.apple.provenance\0";
        dup_name[96..100].copy_from_slice(&184u32.to_be_bytes()); // 152 + 32 = 184
        dup_name[120..124].copy_from_slice(&184u32.to_be_bytes());
        dup_name[152..156].copy_from_slice(&195u32.to_be_bytes());
        dup_name[162] = name1.len() as u8;
        dup_name[163..163 + name1.len()].copy_from_slice(name1);
        assert!(!is_valid_macos_appledouble_header(&dup_name, dup_name.len() as u64));

        // Reject declared `data_length` exceeding the sum of attribute entry lengths (Codex
        // security review: prevents unattributed bytes inside `[data_start, data_start+data_length)`).
        let mut uncovered_tail = valid.clone();
        uncovered_tail[100..104].copy_from_slice(&12u32.to_be_bytes()); // 12 != 11
        assert!(!is_valid_macos_appledouble_header(
            &uncovered_tail,
            uncovered_tail.len() as u64
        ));

        let mut gapped_attrs = two_attrs.clone();
        gapped_attrs[100..104].copy_from_slice(&16u32.to_be_bytes()); // 1-byte gap at 191
        gapped_attrs[152..156].copy_from_slice(&192u32.to_be_bytes()); // 192..196
        assert!(!is_valid_macos_appledouble_header(
            &gapped_attrs,
            gapped_attrs.len() as u64
        ));

        // Reject >256 attribute entries (XNU `check_and_swap_attrhdr` limit).
        let mut too_many_attrs = valid.clone();
        too_many_attrs[118..120].copy_from_slice(&257u16.to_be_bytes());
        assert!(!is_valid_macos_appledouble_header(
            &too_many_attrs,
            too_many_attrs.len() as u64
        ));

        // Reject an unreferenced gap between AD_FINDERINFO and AD_RESOURCE or shifted finder_off.
        let mut inter_entry_gap = valid.clone();
        inter_entry_gap[34..38].copy_from_slice(&3000u32.to_be_bytes()); // finder_end=3050 < rsrc_off=3810
        inter_entry_gap[92..96].copy_from_slice(&3050u32.to_be_bytes());
        assert!(!is_valid_macos_appledouble_header(
            &inter_entry_gap,
            inter_entry_gap.len() as u64
        ));

        // Reject FinderInfo-only header lacking XNU ATTR section.
        let mut no_attr = vec![0u8; 82];
        no_attr[0..4].copy_from_slice(&0x0005_1607u32.to_be_bytes());
        no_attr[4..8].copy_from_slice(&0x0002_0000u32.to_be_bytes());
        no_attr[8..24].copy_from_slice(b"Mac OS X        ");
        no_attr[24..26].copy_from_slice(&2u16.to_be_bytes());
        no_attr[26..30].copy_from_slice(&9u32.to_be_bytes());
        no_attr[30..34].copy_from_slice(&50u32.to_be_bytes());
        no_attr[34..38].copy_from_slice(&32u32.to_be_bytes());
        no_attr[38..42].copy_from_slice(&2u32.to_be_bytes());
        no_attr[42..46].copy_from_slice(&82u32.to_be_bytes());
        no_attr[46..50].copy_from_slice(&0u32.to_be_bytes());
        assert!(!is_valid_macos_appledouble_header(&no_attr, no_attr.len() as u64));

        // Large valid xattr payload (> 64 KiB total_size, header/table <= 64 KiB) MUST PASS,
        // whereas an attr header/table extending past ATTR_MAX_HDR_SIZE (64 KiB) MUST FAIL.
        let large_payload_len: u32 = 70_000;
        let large_data_start: u32 = 152;
        let large_total_size: u32 = large_data_start + large_payload_len;
        let large_finder_len: u32 = large_total_size - 50;
        let large_rsrc_len: u32 = 286;
        let large_file_size = (large_total_size + large_rsrc_len) as usize;
        let mut large_ad = vec![0u8; large_file_size];
        large_ad[..152].copy_from_slice(&valid[..152]);
        large_ad[34..38].copy_from_slice(&large_finder_len.to_be_bytes());
        large_ad[42..46].copy_from_slice(&large_total_size.to_be_bytes());
        large_ad[46..50].copy_from_slice(&large_rsrc_len.to_be_bytes());
        large_ad[92..96].copy_from_slice(&large_total_size.to_be_bytes());
        large_ad[96..100].copy_from_slice(&large_data_start.to_be_bytes());
        large_ad[100..104].copy_from_slice(&large_payload_len.to_be_bytes());
        large_ad[120..124].copy_from_slice(&large_data_start.to_be_bytes());
        large_ad[124..128].copy_from_slice(&large_payload_len.to_be_bytes());
        assert!(is_valid_macos_appledouble_header(
            &large_ad[..65_536],
            large_ad.len() as u64
        ));

        let mut oversize_hdr = large_ad.clone();
        let bad_data_start: u32 = 65_537;
        let bad_payload_len: u32 = large_total_size - bad_data_start;
        oversize_hdr[96..100].copy_from_slice(&bad_data_start.to_be_bytes());
        oversize_hdr[100..104].copy_from_slice(&bad_payload_len.to_be_bytes());
        oversize_hdr[120..124].copy_from_slice(&bad_data_start.to_be_bytes());
        oversize_hdr[124..128].copy_from_slice(&bad_payload_len.to_be_bytes());
        assert!(!is_valid_macos_appledouble_header(
            &oversize_hdr[..65_536],
            oversize_hdr.len() as u64
        ));

        // Sibling name extraction rules.
        assert_eq!(
            appledouble_sibling_name(OsStr::new("._Info.plist")),
            Some(OsString::from("Info.plist"))
        );
        assert_eq!(
            appledouble_sibling_name(OsStr::new(".__CodeSignature")),
            Some(OsString::from("_CodeSignature"))
        );
        for bad_name in ["._", "._.", "._..", "._._Info.plist", "Info.plist", "._a/b"] {
            assert_eq!(
                appledouble_sibling_name(OsStr::new(bad_name)),
                None,
                "expected {bad_name:?} to be rejected"
            );
        }

        // Filesystem sidecar checks & shader cache scan.
        let root = TempDirGuard::create_unique("port-factory-appledouble").unwrap();
        let sc = root.path().join("ShaderCache");
        let ir = sc.join("ir4.0.1-test");
        fs::create_dir_all(&ir).unwrap();

        let shader = ir.join("abc.aw2s");
        let sidecar = ir.join("._abc.aw2s");
        let double_sidecar = ir.join("._._abc.aw2s");
        let orphan = ir.join("._orphan.aw2s");
        fs::write(&shader, b"AW2S").unwrap();
        fs::write(&sidecar, &valid).unwrap();
        fs::write(&double_sidecar, &valid).unwrap();
        fs::write(&orphan, &valid).unwrap();

        assert!(!is_appledouble_sidecar(&sidecar, true));
        assert!(is_appledouble_sidecar(&sidecar, false));
        assert!(!is_appledouble_sidecar(&double_sidecar, false));
        assert!(!is_appledouble_sidecar(&orphan, false));

        // Verify `is_valid_macos_appledouble_file` reads and accepts a >64 KiB xattr sidecar on disk.
        let large_sidecar = ir.join("._large.aw2s");
        fs::write(ir.join("large.aw2s"), b"AW2S").unwrap();
        fs::write(&large_sidecar, &large_ad).unwrap();
        assert!(is_appledouble_sidecar(&large_sidecar, false));
        fs::remove_file(&large_sidecar).unwrap();
        fs::remove_file(ir.join("large.aw2s")).unwrap();

        #[cfg(unix)]
        {
            let link_ad = ir.join("._link.aw2s");
            fs::write(ir.join("link.aw2s"), b"AW2S").unwrap();
            std::os::unix::fs::symlink("._abc.aw2s", &link_ad).unwrap();
            assert!(!is_appledouble_sidecar(&link_ad, false));
            fs::remove_file(&link_ad).unwrap();
            fs::remove_file(ir.join("link.aw2s")).unwrap();
        }

        fs::remove_file(&double_sidecar).unwrap();
        fs::remove_file(&orphan).unwrap();

        let exfat_scan = scan_shader_cache_with_xattr_mode(&sc, root.path(), false);
        assert_eq!(exfat_scan.aw2s_files, 1);
        assert_eq!(exfat_scan.portable_files, 1);

        let apfs_scan = scan_shader_cache_with_xattr_mode(&sc, root.path(), true);
        assert_eq!(apfs_scan.aw2s_files, 2);
        assert_eq!(apfs_scan.portable_files, 2);

        #[cfg(target_os = "macos")]
        assert!(
            volume_supports_native_xattrs(root.path()),
            "macOS temp dir on APFS should report native xattr support"
        );
    }

    #[test]
    fn private_temp_dir_and_file_guards_clean_up_and_persist() {
        use std::io::Write;
        let dir = TempDirGuard::create_private("port-guard-test").unwrap();
        let dir_path = dir.path().to_owned();
        assert!(dir_path.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&dir_path).unwrap().permissions().mode() & 0o777, 0o700);
        }
        let dropped_file_path = {
            let mut tf = TempFileGuard::create_in(&dir_path, ".discard").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(tf.file().metadata().unwrap().permissions().mode() & 0o777, 0o600);
            }
            tf.file_mut().write_all(b"temp").unwrap();
            tf.path.clone()
        };
        assert!(!dropped_file_path.exists());

        let dest = dir_path.join("final.txt");
        fs::write(&dest, b"old").unwrap();
        let mut tf = TempFileGuard::create_in(&dir_path, ".replace").unwrap();
        let staged_path = tf.path.clone();
        tf.file_mut().write_all(b"new").unwrap();
        tf.persist(&dest).unwrap();
        assert!(!staged_path.exists());
        assert_eq!(fs::read(&dest).unwrap(), b"new");

        drop(dir);
        assert!(!dir_path.exists());
    }
}
