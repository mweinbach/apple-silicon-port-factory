//! Windows.Storage 26100.863: `_CheckPathAccess` probes the denied table
//! (2209e9), checks known locations (220c54), then caches a denial (220dec).
//! For unpackaged callers AddDeniedPathForPackage (511448) uses the exact
//! UTF-16 path as the byte key. Grants via direct folders are never cached.

use super::*;
use crate::com::IID_IShellItem2;
use crate::misc::sechost::CapabilityCheck;
use crate::misc::windows_storage::storage_path::path_compare_paths;
use std::collections::VecDeque;
use std::sync::Mutex;

pub(in crate::misc) const LIBRARY_FOLDER: Guid = guid("a5a3563a-5755-4a6f-854e-afa3230b199f");
const NAMESPACE: Guid = guid("28636aa6-953d-11d2-b5d6-00c04fd918d0");

// CheckInProcAccess -> _CheckPathAccessForAppDataLocations (8e8a9),
// unpackaged token branch. These two folders require no library capability.
const APP_DATA: [Guid; 2] = [
    guid("f1b32785-6fba-4fcf-9d55-7b8e7f157091"),
    guid("a520a1a4-1780-4ff6-bd18-167343c5af16"),
];

// Same order as DIRECT_MANIFESTED_FOLDERS. The seven non-library records
// at 648c30, 648cc0..648db0 have no package privacy gate (field +28).
const CAPABILITIES: [&str; DIRECT_MANIFESTED_FOLDERS.len()] = [
    "documentsLibrary",
    "oemPublicDirectory",
    "enterpriseDeviceLockdown",
    "objects3D",
    "videosLibrary",
    "recordedCallsFolder",
    "picturesLibrary",
];

#[derive(Default)]
struct Denials {
    initialized: bool,
    generation: u64,
    paths: VecDeque<Box<[u16]>>,
}

static CACHE: Mutex<Denials> = Mutex::new(Denials {
    initialized: false,
    generation: 0,
    paths: VecDeque::new(),
});

pub(super) unsafe fn check_direct_folder(token: HANDLE, units: &[u16]) -> bool {
    let generation = {
        let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if cache.paths.iter().any(|key| &**key == units) {
            return false;
        }
        cache.generation
    };
    let granted = accessible_folder(token, units);
    // Do not repopulate a stale result across a concurrent ClearAll.
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.initialized = true;
    if !granted && cache.generation == generation && !cache.paths.iter().any(|key| &**key == units) {
        if cache.paths.len() == 128 {
            cache.paths.pop_front();
        }
        cache.paths.push_back(units.into());
    }
    granted
}

unsafe fn accessible_folder(token: HANDLE, units: &[u16]) -> bool {
    let Ok(path) = String::from_utf16(units) else {
        return false;
    };
    if !is_clean_local_drive_path(&path) || path.split('\\').any(|part| part.ends_with([' ', '.']))
    {
        return false;
    }
    let Ok(host) = checked_host(&path, false) else {
        return false;
    };
    match host.symlink_metadata() {
        Ok(meta) if meta.is_file() || meta.is_dir() => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        _ => return false,
    }
    let query = to_wide_z(&path);
    let direct = DIRECT_MANIFESTED_FOLDERS.iter().zip(CAPABILITIES.map(Some));
    for (id, capability) in APP_DATA.iter().map(|id| (id, None)).chain(direct) {
        let Some(root) = resolve_known_folder_dos_string(id) else {
            continue;
        };
        if path_compare_paths(to_wide_z(&root).as_ptr(), query.as_ptr()) & 0xa == 0
            || !checked_host(&root, false).is_ok_and(|base| host.starts_with(base))
            || verified_folder_nt_segments(&root).is_none()
        {
            continue;
        }
        let Some(capability) = capability else { return true };
        let mut allowed = 0;
        if CapabilityCheck(token, to_wide_z(capability).as_ptr(), &mut allowed) >= 0 && allowed != 0
        {
            return true;
        }
    }
    false
}

// Recognize the four user library descriptors parsed by this provider.
// An extension alone is not evidence of a library namespace.
pub(in crate::misc) unsafe fn is_library_file(path: &str) -> bool {
    let Some((_, file)) = path.rsplit_once('\\') else {
        return false;
    };
    let Some((name, _)) = LIBRARY_BACKING_FOLDERS
        .iter()
        .find(|(n, _)| file.eq_ignore_ascii_case(n))
    else {
        return false;
    };
    let Some(roaming) = resolve_known_folder_dos_string(&FOLDERID_ROAMING_APPDATA) else {
        return false;
    };
    path.eq_ignore_ascii_case(&format!(r"{roaming}\Microsoft\Windows\Libraries\{name}"))
        && matches!(parse_library_ms_urls(name), LibrarySpec::Urls(urls) if !urls.is_empty())
}

// IsLibrary (eedf4) uses IShellItem2::GetCLSID(PKEY_NamespaceCLSID).
// Keep the cache unlocked through all three callouts, including Release.
unsafe fn is_library(item: *mut c_void) -> Result<bool, HRESULT> {
    let watch = MethodWatch::capture(item, [0])?;
    let Some(iface) = guarded_qi(item, &watch, &IID_IShellItem2, [2])? else {
        return Ok(false);
    };
    watch.target(0)?;
    let method = MethodWatch::capture(iface.ptr, [14])?;
    let stage = ProcessView::new(36).ok_or(E_OUTOFMEMORY)?;
    let key = stage.as_ptr().cast::<u8>();
    key.cast::<Guid>().write_unaligned(NAMESPACE);
    key.add(16).cast::<u32>().write_unaligned(6);
    let clsid = key.add(20).cast::<Guid>();
    let hr = crate::call_guest8(
        method.target(14)?,
        iface.ptr as u64,
        key as u64,
        clsid as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    method.target(14)?;
    watch.target(0)?;
    Ok(hr >= 0 && clsid.read_unaligned() == LIBRARY_FOLDER)
}

/// Windows.Storage #170 (2785d0): no item queries before cache creation.
pub unsafe extern "win64" fn DataAccessCaches_InvalidateForLibrary(item: *mut c_void) {
    if !CACHE.lock().unwrap_or_else(|e| e.into_inner()).initialized {
        return;
    }
    let Some(_depth) = DepthGuard::enter() else {
        return;
    };
    if is_library(item) == Ok(true) {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.paths.clear();
        cache.generation = cache.generation.wrapping_add(1);
    }
}
